#!/usr/bin/env python3
"""Compute the audit inventory for one capability tree.

Input: ``docs/architecture/capability-catalog.json`` (already validated by
``scripts/generate-capability-catalog.py``) plus the manifests and sources it
points at.
Output: a JSON inventory on stdout, or ``--out <path>``; ``--check`` fails when
a committed inventory differs from a fresh one.

Design rules:

* deterministic: the same tree produces byte-identical JSON. Every list is
  sorted, keys are sorted, and the only environment-derived field
  (``commit``) is isolated under ``"snapshot"`` so a pure source change is still
  visible as a diff;
* capability-scoped: one ``--capability <id>`` per run, so an audit of
  ``features`` never silently absorbs numbers from ``core``;
* tree-complete: a capability root may contain nested capabilities (the
  ``features`` root also holds ``intelligence`` at ``features/coding``). The
  inventory covers the whole subtree, records which capability declared each
  crate, and reports the direct/nested split rather than quietly reporting the
  direct crates alone -- a capability-scoped count that silently omits a nested
  capability is worse than no count, because it looks authoritative;
* honest about the boundary: anything this script cannot know is reported as
  unknown or as a bare string, never as a passing verdict.

Counting rules, stated because "LOC" and "test count" are otherwise ambiguous
and two auditors will otherwise produce two different correct-looking numbers:

* ``loc``        physical lines of ``**/*.rs`` under the crate, blank lines
                 and comments included. Reproducible with ``cat | wc -l``.
* ``code``       ``loc`` minus blank lines and lines whose first non-space
                 character is ``//``. Block comments and doc comments are NOT
                 excluded; excluding them needs a real parser.
* ``unit_tests`` ``#[test]`` and ``#[tokio::test]`` attributes *inside the
                 crate*.
* ``gate_tests`` ``#[test]`` attributes in the files the capability's
                 ``test_commands`` reach through ``--test <name>``, resolved via
                 the owning package's ``[[test]] path``. These live in a
                 different crate (``wind-runtime`` for the system gates), so
                 they are counted separately and never folded into
                 ``unit_tests``.

Limitations, stated on purpose:

* Text counting only. A test that does not compile still counts, and a file of
  commented-out tests counts. This script reports that a ``test_command``
  *resolves to a real file*, never that it is green — run the command to know
  that.
* ``owned_state_machines`` is compared against the capability's own source
  files only. A machine implemented in another crate reads as absent, which is
  reported as ``not_found`` rather than as an error.
* ``owned_state_machines`` names are labels, not identifiers: manifests mix
  both styles (``agent/CAPABILITY.toml`` writes ``TurnState``,
  ``features/CAPABILITY.toml`` writes ``segment_ledger``), and the Rust type is
  CamelCase. Each name is therefore resolved to an identifier first (see
  ``rust_identifier``) and the identifier is searched, not the raw string. The
  resolved identifier is reported next to the name so the mapping is auditable,
  and a name that resolves to nothing is reported as absent rather than guessed
  at. A descriptive label with no matching type stays ``false``, which is the
  honest answer and not a search failure -- ``features/ARCHITECTURE.md`` lists
  which of its labels those are.
* The search is a whole-word regex over the same lines the ``code`` metric
  counts, so whole-line ``//`` comments and ``///`` docs do not count as
  evidence. Trailing comments and string literals are NOT excluded -- that
  needs a Rust lexer, and the known residue is one entry repo-wide
  (``router``'s ``retry``, matching the word inside a string).
* ``--check`` trusts the catalog. A stale catalog yields a stale inventory, not
  a failure; run ``generate-capability-catalog.py --check`` first.

Usage:

    python docs/audit/inventory.py --capability features
    python docs/audit/inventory.py --capability features --out inventory.json
    python docs/audit/inventory.py --capability features --check --out inventory.json
"""

from __future__ import annotations

import argparse
import json
import re
import shlex
import subprocess
import sys
import tomllib
from pathlib import Path

CATALOG_RELATIVE = "docs/architecture/capability-catalog.json"

TEST_ATTR = re.compile(r"^\s*#\[(?:tokio::)?test\b")


class InventoryError(Exception):
    """A condition that makes the inventory untrustworthy."""


def repo_root() -> Path:
    """Walk up from this file to the directory holding the catalog."""
    for candidate in [Path(__file__).resolve().parent, *Path(__file__).resolve().parents]:
        if (candidate / CATALOG_RELATIVE).is_file():
            return candidate
    raise InventoryError(f"cannot locate repo root: {CATALOG_RELATIVE} not found above {__file__}")


def git_commit(root: Path) -> str:
    """The current commit, or ``unknown`` outside a work tree."""
    try:
        done = subprocess.run(
            ["git", "rev-parse", "--short=12", "HEAD"],
            cwd=root,
            capture_output=True,
            text=True,
            check=True,
        )
    except (OSError, subprocess.CalledProcessError):
        return "unknown"
    return done.stdout.strip() or "unknown"


def rust_files(directory: Path) -> list[Path]:
    return sorted(p for p in directory.rglob("*.rs") if "target" not in p.parts)


def is_code_line(stripped: str) -> bool:
    """The ``code`` rule: not blank, and not a whole-line ``//`` comment."""
    return bool(stripped) and not stripped.startswith("//")


def code_text(text: str) -> str:
    """Keep only the lines ``count_lines`` would credit to ``code``."""
    return "\n".join(line for line in text.splitlines() if is_code_line(line.strip()))


def count_lines(path: Path) -> tuple[int, int]:
    """Return ``(loc, code)`` for one file.

    ``code`` drops blank lines and whole-line ``//`` comments. A trailing
    comment on a code line stays counted, because the alternative is a parser.
    """
    loc = 0
    code = 0
    for line in path.read_text(encoding="utf-8", errors="replace").splitlines():
        loc += 1
        if is_code_line(line.strip()):
            code += 1
    return loc, code


def count_test_attrs(paths: list[Path]) -> int:
    total = 0
    for path in paths:
        for line in path.read_text(encoding="utf-8", errors="replace").splitlines():
            if TEST_ATTR.match(line):
                total += 1
    return total


def scan_workspace_packages(root: Path) -> dict[str, Path]:
    """Map every ``[package] name`` in the repo to its ``Cargo.toml``."""
    packages: dict[str, Path] = {}
    for manifest in sorted(root.rglob("Cargo.toml")):
        if "target" in manifest.parts:
            continue
        try:
            data = tomllib.loads(manifest.read_text(encoding="utf-8"))
        except (OSError, tomllib.TOMLDecodeError):
            continue
        name = data.get("package", {}).get("name")
        if isinstance(name, str):
            packages[name] = manifest
    return packages


def scan_test_targets(manifest: Path) -> dict[str, Path]:
    """Map each ``[[test]] name`` in one manifest to its resolved file."""
    try:
        data = tomllib.loads(manifest.read_text(encoding="utf-8"))
    except (OSError, tomllib.TOMLDecodeError):
        return {}
    targets: dict[str, Path] = {}
    for target in data.get("test", []):
        name = target.get("name")
        relative = target.get("path")
        if not isinstance(name, str):
            continue
        if isinstance(relative, str):
            targets[name] = (manifest.parent / relative).resolve()
        else:
            # No explicit path: cargo looks in <pkg>/tests/<name>.rs, then
            # <pkg>/tests/<name>/main.rs.
            for candidate in (
                manifest.parent / "tests" / f"{name}.rs",
                manifest.parent / "tests" / name / "main.rs",
            ):
                if candidate.is_file():
                    targets[name] = candidate.resolve()
                    break
    return targets


def parse_test_commands(commands: list[str]) -> list[tuple[str | None, str]]:
    """Extract every ``(package, test_name)`` pair from ``test_commands``."""
    pairs: list[tuple[str | None, str]] = []
    for command in commands:
        try:
            parts = shlex.split(command)
        except ValueError:
            continue
        packages = [parts[i + 1] for i, t in enumerate(parts) if t == "-p" and i + 1 < len(parts)]
        for index, token in enumerate(parts):
            if token == "--test" and index + 1 < len(parts):
                name = parts[index + 1]
                for package in packages or [None]:
                    pairs.append((package, name))
    return pairs


def rust_identifier(name: str) -> str:
    """Map a manifest state-machine label to the Rust identifier to search for.

    The repo mixes two styles in ``owned_state_machines``: ``agent`` writes the
    real identifier (``TurnState``), ``features`` writes a snake_case label
    (``segment_ledger``) for the type ``SegmentLedger``. So a name that already
    carries an upper-case letter is taken as the identifier it is, and a
    snake_case name is capitalised per ``_``-separated part. Nothing else is
    attempted: a label that does not name a type simply does not resolve, and
    reporting that is the point.
    """
    if any(character.isupper() for character in name):
        return name
    return "".join(part[:1].upper() + part[1:] for part in name.split("_") if part)


def machine_entry(owner: dict, name: str, source_code: list[str]) -> dict:
    """One ``owned_state_machines`` row: the manifest name, the identifier it
    resolved to, and whether that identifier occurs in the capability's code.

    All three are reported so a reader can audit the mapping instead of trusting
    it, and so ``found_in_capability_source`` keeps its meaning for existing
    consumers: it is a whole-word match on ``identifier``, not a verdict that a
    state machine exists.
    """
    identifier = rust_identifier(name)
    pattern = re.compile(rf"\b{re.escape(identifier)}\b")
    return {
        "owner": owner.get("id"),
        "name": name,
        "identifier": identifier,
        "found_in_capability_source": any(pattern.search(text) for text in source_code),
    }


def build(root: Path, capability_id: str) -> dict:
    catalog_path = root / CATALOG_RELATIVE
    if not catalog_path.is_file():
        raise InventoryError(f"{CATALOG_RELATIVE} is missing; run scripts/generate-capability-catalog.py")
    catalog = json.loads(catalog_path.read_text(encoding="utf-8"))
    capabilities = catalog.get("capabilities", [])
    if isinstance(capabilities, dict):
        capabilities = [dict(v, id=v.get("id", k)) for k, v in capabilities.items()]

    matches = [c for c in capabilities if c.get("id") == capability_id]
    if not matches:
        known = ", ".join(sorted(str(c.get("id")) for c in capabilities))
        raise InventoryError(f"unknown capability {capability_id!r}; catalog has: {known}")
    capability = matches[0]

    # A capability root may hold nested capabilities; the audit covers the whole
    # subtree, not just the crates this one manifest declares.
    root_prefix = str(capability.get("root", "")).rstrip("/") + "/"
    nested = sorted(
        (c for c in capabilities if str(c.get("root", "")).startswith(root_prefix)),
        key=lambda c: str(c.get("id")),
    )
    scope = [capability, *nested]

    packages = scan_workspace_packages(root)
    test_targets: dict[tuple[str, str], Path] = {}
    for package, manifest in packages.items():
        for name, path in scan_test_targets(manifest).items():
            test_targets[(package, name)] = path

    crates: list[dict] = []
    seen: set[str] = set()
    for owner in scope:
        for crate_path in owner.get("crates", []):
            if crate_path in seen:
                raise InventoryError(
                    f"crate {crate_path} is claimed by both {capability_id!r} and "
                    f"{owner.get('id')!r}; the catalog generator should have caught this"
                )
            seen.add(crate_path)
            directory = root / crate_path
            if not directory.is_dir():
                raise InventoryError(f"crate path from the catalog does not exist: {crate_path}")
            files = rust_files(directory)
            loc = code = 0
            for path in files:
                file_loc, file_code = count_lines(path)
                loc += file_loc
                code += file_code
            crates.append(
                {
                    "path": crate_path,
                    "owner": owner.get("id"),
                    "rust_files": len(files),
                    "loc": loc,
                    "code": code,
                    "unit_tests": count_test_attrs(files),
                    "integration_test_files": sorted(
                        str(p.relative_to(root)).replace("\\", "/")
                        for p in (directory / "tests").rglob("*.rs")
                    )
                    if (directory / "tests").is_dir()
                    else [],
                }
            )
    crates.sort(key=lambda c: c["path"])

    # Gate tests: resolved through the packages named in the commands.
    commands: list[dict] = [
        {"owner": owner.get("id"), "command": command}
        for owner in scope
        for command in owner.get("test_commands", [])
    ]
    gates: list[dict] = []
    for entry in commands:
        for package, name in parse_test_commands([entry["command"]]):
            path = test_targets.get((package, name)) if package else None
            if path is None and package is None:
                candidates = [p for (pkg, n), p in test_targets.items() if n == name]
                path = candidates[0] if len(candidates) == 1 else None
            gates.append(
                {
                    "owner": entry["owner"],
                    "package": package,
                    "target": name,
                    "resolved": str(path.relative_to(root)).replace("\\", "/")
                    if path is not None and path.is_file()
                    else None,
                    "tests": count_test_attrs([path]) if path is not None and path.is_file() else None,
                }
            )

    crate_files = [root / c["path"] for c in crates]
    sources = [p for directory in crate_files for p in rust_files(directory)]
    source_code = [code_text(p.read_text(encoding="utf-8", errors="replace")) for p in sources]
    machines = [
        machine_entry(owner, name, source_code)
        for owner in scope
        for name in owner.get("owned_state_machines", [])
    ]
    machines.sort(key=lambda m: (str(m["owner"]), m["name"]))

    return {
        "schema_version": 1,
        "capability": {
            "id": capability_id,
            "root": capability.get("root"),
            "manifest": capability.get("manifest"),
            "dependencies": capability.get("dependencies", []),
            "nested_capabilities": [
                {"id": c.get("id"), "root": c.get("root"), "manifest": c.get("manifest")}
                for c in nested
            ],
        },
        "snapshot": {
            "commit": git_commit(root),
            "catalog_capability_count": catalog.get("capability_count"),
        },
        "totals": {
            "crates": len(crates),
            "direct_crates": len(capability.get("crates", [])),
            "nested_capabilities": len(nested),
            "rust_files": sum(c["rust_files"] for c in crates),
            "loc": sum(c["loc"] for c in crates),
            "code": sum(c["code"] for c in crates),
            "unit_tests": sum(c["unit_tests"] for c in crates),
            "gate_tests": sum(g["tests"] or 0 for g in gates),
        },
        "crates": crates,
        "gate_tests": gates,
        "owned_state_machines": machines,
        "test_commands": commands,
    }


def render(inventory: dict) -> str:
    return json.dumps(inventory, indent=2, sort_keys=True, ensure_ascii=False) + "\n"


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--capability", required=True, help="capability id from the catalog, e.g. features")
    parser.add_argument("--out", help="write the JSON here instead of stdout")
    parser.add_argument("--check", action="store_true", help="fail when --out differs from a fresh run")
    args = parser.parse_args(argv)

    try:
        inventory = build(repo_root(), args.capability)
    except InventoryError as error:
        print(f"error: {error}", file=sys.stderr)
        return 1

    rendered = render(inventory)

    if args.check:
        if not args.out:
            print("error: --check needs --out to compare against", file=sys.stderr)
            return 1
        target = Path(args.out)
        if not target.is_file():
            print(f"error: {args.out} is missing; run without --check", file=sys.stderr)
            return 1
        if target.read_text(encoding="utf-8") != rendered:
            print(
                f"error: {args.out} is stale; rerun "
                f"python docs/audit/inventory.py --capability {args.capability} --out {args.out}",
                file=sys.stderr,
            )
            return 1
        print(f"[audit] {args.out} up to date ({inventory['totals']['crates']} crates)")
        return 0

    if args.out:
        target = Path(args.out)
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(rendered, encoding="utf-8", newline="\n")
        totals = inventory["totals"]
        print(
            f"[audit] wrote {args.out} ({totals['crates']} crates, "
            f"{totals['loc']} loc, {totals['unit_tests']} unit tests, "
            f"{totals['gate_tests']} gate tests)"
        )
    else:
        sys.stdout.write(rendered)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
