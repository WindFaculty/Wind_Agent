#!/usr/bin/env python3
"""Capture current source and SQLite inventory without replacing historical runs."""
from __future__ import annotations

import datetime as dt
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import tomllib


def main() -> int:
    root = Path(__file__).resolve().parent.parent
    folders = ("core", "agent", "runtime", "services", "features", "infrastructure", "apps", "integrations", "evaluation", "tests")
    excluded = {"target", "node_modules", ".git", ".venv", ".claude", ".wind", "dist"}
    files = {}
    for name in folders:
        for directory, dirs, names in os.walk(root / name):
            dirs[:] = [d for d in dirs if d not in excluded]
            for filename in names:
                if filename.endswith(".rs"):
                    path = Path(directory) / filename
                    data = path.read_bytes()
                    files[path.relative_to(root).as_posix()] = {"physical_lines": data.count(b"\n"), "sha256": hashlib.sha256(data).hexdigest()}
    catalog = json.loads((root / "docs/architecture/capability-catalog.json").read_text(encoding="utf-8"))
    cargo = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))
    db = sqlite3.connect(":memory:")
    migrations = {}
    for path in sorted((root / "migrations/sqlite").glob("*.sql")):
        db.executescript(path.read_text(encoding="utf-8"))
        migrations[path.name] = hashlib.sha256(path.read_bytes()).hexdigest()
    tables = [r[0] for r in db.execute("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name")]
    indexes = [r[0] for r in db.execute("SELECT name FROM sqlite_master WHERE type='index' AND name NOT LIKE 'sqlite_%' ORDER BY name")]
    db.close()
    status = subprocess.check_output(["git", "status", "--porcelain", "-uall"], cwd=root, text=True).splitlines()
    capture = {
        "captured_at": dt.datetime.now(dt.timezone.utc).isoformat(),
        "head_sha": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).strip(),
        "worktree_dirty": bool(status), "changed_paths": status,
        "measurement_method": {"rust_lines": "count LF bytes in *.rs beneath ten source/test top-level areas; exclude target/node_modules/.git/.venv/.claude/.wind/dist; include comments and blanks, exclude generated evidence copies",
                               "workspace_members": "Cargo.toml [workspace].members (explicit entries)",
                               "capabilities": "generated capability-catalog.json; independently gate --check",
                               "schema": "apply all SQL migrations in filename order to SQLite :memory:, query sqlite_master; exclude sqlite_% and schema_versions domain ledger"},
        "size": {"rust_physical_lines_total": sum(v["physical_lines"] for v in files.values()),
                 "workspace_members": len(cargo["workspace"]["members"]),
                 "capability_manifests": len(catalog["capabilities"]), "rust_files": len(files)},
        "persistence": {"migrations": len(migrations), "domain_tables": len([t for t in tables if t != "schema_versions"]),
                        "indexes": len(indexes), "table_names": tables, "index_names": indexes, "migration_sha256": migrations},
        "source_files": files,
        "acceptance": "inventory only; no workspace correctness/agent baseline/production readiness inference"
    }
    out = root / "evidence/v2_execution/ground-truth.json"
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(capture, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(json.dumps({"evidence": str(out.relative_to(root)), "size": capture["size"],
                      "persistence": {k: capture["persistence"][k] for k in ("migrations", "domain_tables", "indexes")}}, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
