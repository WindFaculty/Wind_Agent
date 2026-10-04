#!/usr/bin/env python3
"""Re-derive the SQLite table and index counts, and fail if the docs drift.

WHY THIS FILE EXISTS
--------------------
`docs/roadmap/BASELINE.json` records 38 domain tables and, until this file was
written, 48 indexes. The 48 was wrong, and the reason it was wrong is the more
useful part: it counted `CREATE` STATEMENTS rather than created NAMES.

Migration `0010_control_execution_waiting_approval.sql` rebuilds the
`control_executions` table -- rename at :1, `CREATE TABLE` at :3, `DROP TABLE`
at :47 -- so that table and its three indexes are each written twice in the
source, once by 0007 and once by 0010. A looser regex additionally matches the
prose comment at `0011_delegation_writer.sql:12` ("two CREATE TABLE, four
CREATE INDEX"), which lifts the statement count to the 40/48 the baseline used
to quote.

The explanation pinned beside the old number was worse: it blamed
`CREATE TABLE IF NOT EXISTS`. That string occurs ZERO times in
`migrations/sqlite/*.sql`, so it cannot have caused any discrepancy. A pinned
method that is itself wrong is worse than no pinned method, because it reads
like a check.

WHAT MAKES THIS A GATE AND NOT A COMMENT
----------------------------------------
The counts are not re-derived by reading the SQL a second way. All 14
migrations are applied to a real, in-memory SQLite database and the result is
read back out of `sqlite_master`. That is a genuinely independent path: the
database engine resolves `ALTER TABLE ... RENAME TO` and the table rebuild on
its own terms, so a migration that would break at runtime breaks here too.

Stdlib only. No cargo, no built tree, no network -- so this can run on a clean
CI checkout where nothing has been compiled.

Run: python scripts/check-schema-counts.py [--json]
"""

from __future__ import annotations

import argparse
import glob
import json
import os
import re
import sqlite3
import sys

REPO_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
MIGRATION_DIR = os.path.join(REPO_ROOT, "migrations", "sqlite")

# Kept in step with docs/roadmap/BASELINE.json `persistence`.
EXPECTED_TABLES = 38
EXPECTED_INDEXES = 44

FAILURES: list[str] = []


def migrations() -> list[str]:
    return sorted(glob.glob(os.path.join(MIGRATION_DIR, "*.sql")))


def build_database(files: list[str]) -> sqlite3.Connection | None:
    """Apply every migration in order to a throwaway database.

    A migration that cannot run is reported as a failed check naming the file
    and SQLite's own message. The first version of this function let
    `executescript` raise, so a broken migration surfaced as a Python
    traceback -- correct exit code, but the reader learns nothing about which
    migration broke or why, and a stack trace reads like a bug in this gate
    rather than a defect in the schema.
    """
    db = sqlite3.connect(":memory:")
    for path in files:
        name = os.path.basename(path)
        try:
            with open(path, encoding="utf-8") as handle:
                db.executescript(handle.read())
        except (sqlite3.Error, OSError) as exc:
            check(f"migration {name} applies cleanly", False, f"{type(exc).__name__}: {exc}")
            db.close()
            return None
        check(f"migration {name} applies cleanly", True)
    db.commit()
    return db


def from_sqlite_master(db: sqlite3.Connection, kind: str) -> list[str]:
    rows = db.execute(
        "select name from sqlite_master where type = ? and name not like 'sqlite_%' order by name",
        (kind,),
    ).fetchall()
    return [row[0] for row in rows]


def from_text(files: list[str], pattern: str) -> tuple[int, int]:
    """(statements in the source, distinct names among them).

    Kept only so the gate can print WHY the two disagree. It is not the source
    of truth and must never become one.
    """
    statements = 0
    names: set[str] = set()
    compiled = re.compile(pattern, re.IGNORECASE)
    for path in files:
        with open(path, encoding="utf-8") as handle:
            for match in compiled.finditer(handle.read()):
                statements += 1
                names.add(match.group(1))
    return statements, len(names)


def check(label: str, condition: bool, detail: str = "") -> None:
    print(f"  [{'ok  ' if condition else 'FAIL'}] {label}" + (f" -- {detail}" if detail else ""))
    if not condition:
        FAILURES.append(label)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--json", action="store_true", help="emit a machine-readable summary")
    args = parser.parse_args()

    files = migrations()
    print(f"applying {len(files)} migration(s) from {MIGRATION_DIR}")

    db = build_database(files)
    if db is None:
        print("\nat least one migration does not apply; the counts below are not evidence.")
        print(f"FAILED: {len(FAILURES)} check(s) -- " + "; ".join(FAILURES))
        return 1
    tables = from_sqlite_master(db, "table")
    indexes = from_sqlite_master(db, "index")
    triggers = from_sqlite_master(db, "trigger")

    tab_statements, tab_names = from_text(
        files, r"CREATE\s+TABLE\s+(?:IF\s+NOT\s+EXISTS\s+)?(\w+)"
    )
    idx_statements, idx_names = from_text(
        files, r"CREATE\s+(?:UNIQUE\s+)?INDEX\s+(?:IF\s+NOT\s+EXISTS\s+)?(\w+)"
    )
    if_not_exists = sum(
        len(re.findall(r"IF\s+NOT\s+EXISTS", open(p, encoding="utf-8").read(), re.IGNORECASE))
        for p in files
    )

    print("\nground truth (sqlite_master after applying every migration)")
    check(
        f"domain table count is {EXPECTED_TABLES}",
        len(tables) == EXPECTED_TABLES,
        f"got {len(tables)}",
    )
    check(
        f"index count is {EXPECTED_INDEXES}",
        len(indexes) == EXPECTED_INDEXES,
        f"got {len(indexes)}",
    )

    print("\nwhy the old number was wrong")
    check(
        "counting CREATE statements over-counts tables, so the count must be by name",
        tab_statements > len(tables),
        f"{tab_statements} statements vs {len(tables)} distinct names",
    )
    check(
        "counting CREATE statements over-counts indexes, so the count must be by name",
        idx_statements > len(indexes),
        f"{idx_statements} statements vs {len(indexes)} distinct names",
    )
    check(
        "'IF NOT EXISTS' does NOT occur, so it cannot be the explanation anyone gave",
        if_not_exists == 0,
        f"{if_not_exists} occurrence(s); the old baseline blamed this string for a discrepancy it cannot cause",
    )

    print("\nno count is load-bearing on a trigger or an internal index")
    check(
        "no triggers are being counted as indexes",
        len(triggers) == 0,
        f"{len(triggers)} trigger(s)",
    )

    print()
    if args.json:
        print(json.dumps({
            "domain_tables": len(tables),
            "indexes": len(indexes),
            "triggers": len(triggers),
            "table_create_statements": tab_statements,
            "index_create_statements": idx_statements,
            "if_not_exists_occurrences": if_not_exists,
            "tables": tables,
            "indexes_named": indexes,
        }, indent=2))

    if FAILURES:
        print(f"FAILED: {len(FAILURES)} check(s) -- " + "; ".join(FAILURES))
        print("docs/roadmap/BASELINE.json `persistence` now disagrees with the migrations.")
        return 1
    print(f"ok: {len(tables)} domain tables, {len(indexes)} indexes -- matches docs/roadmap/BASELINE.json")
    return 0


if __name__ == "__main__":
    sys.exit(main())
