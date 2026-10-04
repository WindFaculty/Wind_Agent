#!/usr/bin/env python3
"""Generate the deterministic capability catalog (WA02.P4).

Inputs: every ``CAPABILITY.toml`` owner manifest in the repository.
Output: ``docs/architecture/capability-catalog.json``.

Design rules (WA02.P4.T2/T3):

* deterministic: capabilities and every list are sorted, keys are sorted and
  there is no timestamp, so the same manifests always produce the same bytes;
* validating: every ``root`` and ``crate`` path must exist, a crate may not be
  owned by two capabilities, every ``dependencies`` id must exist and the
  capability graph must be acyclic;
* drift-aware: ``--check`` fails (exit 1) when the committed catalog does not
  match a fresh generation, so CI catches a manifest change that was not
  regenerated.

Limitations (stated on purpose): ``public_entrypoints`` are declared in the
manifest. This script does not parse Rust public signatures, so it makes no
claim of exhaustive public-surface coverage; macro/cfg-generated symbols are
out of scope. Treat the catalog as a navigation index, not a compiler.
"""

from __future__ import annotations

import argparse
import json
import sys
import tomllib
from pathlib import Path

SCHEMA_VERSION = 1
CATALOG_RELATIVE = Path("docs/architecture/capability-catalog.json")
MANIFEST_NAME = "CAPABILITY.toml"

# Directories that are not part of the shipped workspace.
SKIP_DIRS = {
    ".git",
    ".venv",
    ".venv-tbench",
    ".wind",
    ".wind-openrouter-smoke",
    "target",
    "artifacts",
    "benchmark_runs",
    "dist",
    "spikes",
    "node_modules",
    ".pytest_cache",
    # Workflow agents run in git worktrees at `.claude/worktrees/<run>/`,
    # which are full checkouts of this repo living INSIDE it. Each one carries
    # a copy of every CAPABILITY.toml, so with two agents live this gate failed
    # on "duplicate capability id 'agent'" -- a red that means "agents are
    # running", not "the manifests are wrong". A CI gate whose result depends
    # on the machine's current workload is not measuring the catalog.
    ".claude",
}


class CatalogError(Exception):
    """A manifest or layout problem that must fail generation."""


def repo_root() -> Path:
    return Path(__file__).resolve().parent.parent


def discover_manifests(root: Path) -> list[Path]:
    manifests: list[Path] = []
    for path in root.rglob(MANIFEST_NAME):
        relative = path.relative_to(root)
        if any(part in SKIP_DIRS for part in relative.parts[:-1]):
            continue
        manifests.append(path)
    return sorted(manifests, key=lambda item: item.relative_to(root).as_posix())


def load_manifest(root: Path, path: Path) -> dict:
    relative = path.relative_to(root).as_posix()
    with path.open("rb") as handle:
        try:
            data = tomllib.load(handle)
        except tomllib.TOMLDecodeError as error:
            raise CatalogError(f"{relative}: invalid TOML: {error}") from error

    required = [
        "schema_version",
        "id",
        "root",
        "crates",
        "public_entrypoints",
        "owned_tables",
        "owned_state_machines",
        "dependencies",
        "test_commands",
    ]
    for key in required:
        if key not in data:
            raise CatalogError(f"{relative}: missing required key {key!r}")
    if data["schema_version"] != SCHEMA_VERSION:
        raise CatalogError(
            f"{relative}: schema_version {data['schema_version']!r} != {SCHEMA_VERSION}"
        )
    if not data["root"] or not isinstance(data["root"], str):
        raise CatalogError(f"{relative}: root must be a non-empty string")
    for key in ("crates", "public_entrypoints", "owned_tables", "owned_state_machines", "dependencies", "test_commands"):
        if not isinstance(data[key], list) or not all(
            isinstance(entry, str) and entry for entry in data[key]
        ):
            raise CatalogError(f"{relative}: {key} must be a list of non-empty strings")

    data["manifest"] = relative
    return data


def validate_layout(root: Path, manifests: list[dict]) -> None:
    seen_ids: dict[str, str] = {}
    owners: dict[str, str] = {}

    for manifest in manifests:
        manifest_id = manifest["id"]
        if manifest_id in seen_ids:
            raise CatalogError(
                f"duplicate capability id {manifest_id!r}: "
                f"{seen_ids[manifest_id]} and {manifest['manifest']}"
            )
        seen_ids[manifest_id] = manifest["manifest"]

        capability_root = root / manifest["root"]
        if not capability_root.is_dir():
            raise CatalogError(
                f"{manifest['manifest']}: root {manifest['root']!r} does not exist"
            )

        for crate in manifest["crates"]:
            crate_dir = root / crate
            if not (crate_dir / "Cargo.toml").is_file():
                raise CatalogError(
                    f"{manifest['manifest']}: crate {crate!r} has no Cargo.toml"
                )
            if not crate.startswith(f"{manifest['root']}/"):
                raise CatalogError(
                    f"{manifest['manifest']}: crate {crate!r} is outside root "
                    f"{manifest['root']!r}"
                )
            if crate in owners:
                raise CatalogError(
                    f"crate {crate!r} is owned by both {owners[crate]!r} and "
                    f"{manifest_id!r}"
                )
            owners[crate] = manifest_id

        for dependency in manifest["dependencies"]:
            if dependency not in seen_ids:
                # ids seen later in the loop are fine; re-check after the loop.
                pass


def validate_graph(manifests: list[dict]) -> None:
    ids = {manifest["id"] for manifest in manifests}
    graph = {manifest["id"]: list(manifest["dependencies"]) for manifest in manifests}

    for manifest in manifests:
        for dependency in manifest["dependencies"]:
            if dependency not in ids:
                raise CatalogError(
                    f"{manifest['manifest']}: dependency {dependency!r} is not a "
                    "known capability id"
                )
            if dependency == manifest["id"]:
                raise CatalogError(
                    f"{manifest['manifest']}: capability depends on itself"
                )

    visiting: set[str] = set()
    visited: set[str] = set()

    def visit(node: str, stack: list[str]) -> None:
        if node in visited:
            return
        if node in visiting:
            cycle = " -> ".join(stack + [node])
            raise CatalogError(f"capability dependency cycle: {cycle}")
        visiting.add(node)
        for dependency in sorted(graph[node]):
            visit(dependency, stack + [node])
        visiting.remove(node)
        visited.add(node)

    for node in sorted(graph):
        visit(node, [])


def build_catalog(root: Path, manifests: list[dict]) -> dict:
    entries = []
    for manifest in manifests:
        entry = {
            "id": manifest["id"],
            "root": manifest["root"],
            "manifest": manifest["manifest"],
            "crates": sorted(manifest["crates"]),
            "public_entrypoints": sorted(manifest["public_entrypoints"]),
            "owned_tables": sorted(manifest["owned_tables"]),
            "owned_state_machines": sorted(manifest["owned_state_machines"]),
            "dependencies": sorted(manifest["dependencies"]),
            "test_commands": sorted(manifest["test_commands"]),
        }
        if manifest.get("legacy"):
            entry["legacy"] = True
        if manifest.get("split_deadline"):
            entry["split_deadline"] = manifest["split_deadline"]
        entries.append(entry)

    entries.sort(key=lambda item: item["id"])

    table_owners: dict[str, list[str]] = {}
    for entry in entries:
        for table in entry["owned_tables"]:
            table_owners.setdefault(table, []).append(entry["id"])
    conflicts = {
        table: sorted(owner_ids)
        for table, owner_ids in sorted(table_owners.items())
        if len(owner_ids) > 1
    }
    if conflicts:
        raise CatalogError(f"table(s) with multiple write owners: {conflicts}")

    return {
        "schema_version": SCHEMA_VERSION,
        "generated_from": "CAPABILITY.toml manifests (entrypoints declared, not signature-parsed)",
        "capability_count": len(entries),
        "capabilities": entries,
    }


def render(catalog: dict) -> str:
    return json.dumps(catalog, indent=2, sort_keys=True, ensure_ascii=False) + "\n"


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--check",
        action="store_true",
        help="fail when the committed catalog differs from a fresh generation",
    )
    args = parser.parse_args(argv)

    root = repo_root()
    manifests = [load_manifest(root, path) for path in discover_manifests(root)]
    if not manifests:
        print("error: no CAPABILITY.toml manifests found", file=sys.stderr)
        return 1

    try:
        validate_layout(root, manifests)
        validate_graph(manifests)
        catalog = build_catalog(root, manifests)
    except CatalogError as error:
        print(f"error: {error}", file=sys.stderr)
        return 1

    rendered = render(catalog)
    target = root / CATALOG_RELATIVE

    if args.check:
        if not target.is_file():
            print(f"error: {CATALOG_RELATIVE} is missing; run the generator", file=sys.stderr)
            return 1
        committed = target.read_text(encoding="utf-8")
        if committed != rendered:
            print(
                f"error: {CATALOG_RELATIVE} is stale; run "
                "python scripts/generate-capability-catalog.py",
                file=sys.stderr,
            )
            return 1
        print(f"[catalog] up to date ({catalog['capability_count']} capabilities)")
        return 0

    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(rendered, encoding="utf-8", newline="\n")
    print(
        f"[catalog] wrote {CATALOG_RELATIVE} "
        f"({catalog['capability_count']} capabilities)"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
