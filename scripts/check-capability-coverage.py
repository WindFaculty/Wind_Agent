#!/usr/bin/env python3
"""Gate the gap between workspace members and capability manifests (P2.3).

WHY THIS FILE EXISTS
--------------------
`generate-capability-catalog.py` validates the manifests against EACH OTHER.
It never opens the root `Cargo.toml`, so it cannot notice a crate that joined
the workspace and never declared a capability. That gap is written down in
`docs/13-dependency-model.md:42-44` and is the whole reason this file exists:
the roadmap row P2.3 asks for a metric called `unknown capability count`, and
no gate produced that number, so the count could change silently in either
direction.

WHAT THIS FILE ACTUALLY CHECKS
------------------------------
Four things, all derived by reading files:

1. `unknown`     -- a workspace member owned by no manifest and not declared in
                    the baseline exemption list.
2. `dangling`    -- a manifest `crates` entry that has no `Cargo.toml` on disk.
3. `not_member`  -- a manifest `crates` entry that is not a workspace member,
                    i.e. the mirror image of (2): the manifest claims a crate
                    that cargo would never build.
4. `stale`       -- a baseline entry that no longer describes reality: either
                    the crate became covered (remove the exemption) or the crate
                    left the workspace (remove the exemption). Without this
                    direction the baseline would grow forever and the gate would
                    decay into a comment.

Two facts that make the counting non-obvious, both reported rather than assumed:

* Nested capabilities. `AGENTS.md` warns that counting by manifest while
  skipping nested ones yields a short count. This script reports `nested` (the
  manifests whose `root` sits strictly inside another manifest's `root`) and
  `nested_crates` (the crates only reachable through them), so the short count
  is visible instead of being rediscovered each audit.
* Roots are not unique. `apps/desktop`, `apps/host` and `apps/supervisor` all
  declare `root = "apps"`, so `root` cannot key a capability lookup at runtime.
  Reported as `shared_roots`.

WHY IT IS A RATCHET AND NOT A PASS/FAIL ON THE RAW COUNT
---------------------------------------------------------
Four members are legitimately undeclared today (`wind-cli`, `wind-desktop-app`
are app shells; `wind-fixtures` and `wind-architecture-tests` are dev-only).
`docs/13-dependency-model.md` documents each. A gate that is red on a clean tree
is a gate nobody wires up, so the known set lives in
`docs/architecture/capability-coverage-baseline.json` and the gate fails on any
DIFFERENCE from it -- a new gap, or an exemption that stopped applying. The
baseline is checked in, so both directions are reviewable.

Stdlib only. No cargo, no built tree, no network -- this runs on a clean CI
checkout where nothing has been compiled, which is the whole point: the catalog
gate it complements is stdlib-only for the same reason.

Run: python scripts/check-capability-coverage.py [--json] [--root DIR]
      python scripts/check-capability-coverage.py --explain-exemption CRATE
"""

from __future__ import annotations

import argparse
import fnmatch
import json
import sys
import tomllib
from pathlib import Path
from typing import Iterable

MANIFEST_NAME = "CAPABILITY.toml"
BASELINE_RELATIVE = Path("docs/architecture/capability-coverage-baseline.json")

# Mirrors SKIP_DIRS in generate-capability-catalog.py. `.claude` is here
# because workflow agents run git worktrees INSIDE this repo, each carrying a
# copy of every manifest; a coverage number that moves with the machine's
# current agent load is not a measurement of the tree.
SKIP_DIRS = {
    ".git",
    ".claude",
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
}

# `apps/desktop-app` is a Tauri shell (ADR-020) and `apps/cli` is the `wind`
# binary entry point. Neither is a capability: both are entry points that
# compose capabilities that DO declare themselves. The two `tests/support`
# and `tests/architecture` crates are dev-only and exist to serve the gates.
# Recorded with reasons in the baseline JSON so the claim is reviewable there
# rather than being a silent exclusion here.
DEFAULT_EXEMPTION_REASONS = {
    "apps/cli": "app shell / binary entry point (the `wind` binary)",
    "apps/desktop-app": "app shell (Tauri, ADR-020)",
    "tests/architecture/crates/wind-architecture-tests": "dev-only gate crate",
    "tests/support/wind-fixtures": "dev-only test-double crate",
}


class CoverageError(Exception):
    """A layout problem that must fail the gate."""


def repo_root() -> Path:
    return Path(__file__).resolve().parent.parent


def normalize(entry: str) -> str:
    """Path as a repo-relative POSIX string, for comparing across sources."""
    return entry.replace("\\", "/").strip().strip("/")


def discover_manifests(root: Path) -> list[Path]:
    found: list[Path] = []
    for path in root.rglob(MANIFEST_NAME):
        relative = path.relative_to(root)
        if any(part in SKIP_DIRS for part in relative.parts[:-1]):
            continue
        found.append(path)
    return sorted(found, key=lambda item: item.relative_to(root).as_posix())


def expand_member(root: Path, entry: str) -> list[str]:
    """Expand one `[workspace] members` entry; `*` matches within one segment.

    Cargo globs a single path segment at a time, and so does this. An entry
    with no `*` is returned as written -- the caller decides whether it exists,
    because a member that is listed but absent is itself worth reporting.
    """
    if "*" not in entry:
        return [normalize(entry)]
    segments = normalize(entry).split("/")
    candidates = [root]
    for segment in segments:
        next_level: list[Path] = []
        for candidate in candidates:
            if not candidate.is_dir():
                continue
            try:
                names = sorted(
                    child.name
                    for child in candidate.iterdir()
                    if child.is_dir()
                    and fnmatch.fnmatchcase(child.name, segment)
                )
            except OSError:
                continue
            next_level.extend(candidate / name for name in names)
        candidates = next_level
    expanded = []
    for candidate in candidates:
        try:
            expanded.append(normalize(candidate.relative_to(root).as_posix()))
        except ValueError:
            continue
    return expanded


def path_dependency_members(root: Path, seed: Iterable[str]) -> set[str]:
    """Path dependencies inside the tree, which cargo makes implicit members.

    A member's `path = "..."` dependency is a workspace member even when
    `[workspace] members` forgets it. There are none today -- measured, not
    assumed -- so this set is empty and a new one would show up as a member the
    manifests may not have covered.

    Cargo resolves `path` relative to the directory of the manifest that
    declares it, so `../../core/kernel/wind-kernel` inside `apps/cli` means
    `core/kernel/wind-kernel`. Dependencies pointing outside the repository are
    skipped: they are members of some other workspace, not of this one.
    """
    found: set[str] = set()
    seen: set[str] = set()
    pending = [normalize(item) for item in seed]
    sections = ("dependencies", "dev-dependencies", "build-dependencies")
    resolved_root = root.resolve()
    while pending:
        member = pending.pop()
        if member in seen:
            continue
        seen.add(member)
        manifest = root / member / "Cargo.toml"
        if not manifest.is_file():
            continue
        try:
            with manifest.open("rb") as handle:
                data = tomllib.load(handle)
        except (OSError, tomllib.TOMLDecodeError) as error:
            raise CoverageError(f"{member}/Cargo.toml: unreadable: {error}") from error
        for section in sections:
            for spec in (data.get(section) or {}).values():
                if not isinstance(spec, dict):
                    continue
                raw = spec.get("path")
                if not isinstance(raw, str):
                    continue
                target = (manifest.parent / raw).resolve()
                try:
                    relative = target.relative_to(resolved_root)
                except ValueError:
                    continue
                candidate = normalize(relative.as_posix())
                if not candidate or candidate in seen or candidate in found:
                    continue
                found.add(candidate)
                pending.append(candidate)
    return found


def read_workspace_members(root: Path) -> tuple[list[str], list[str], list[str]]:
    """Return (members, missing_paths, excluded_paths) from the root manifest."""
    manifest_path = root / "Cargo.toml"
    if not manifest_path.is_file():
        raise CoverageError("root Cargo.toml is missing")
    with manifest_path.open("rb") as handle:
        try:
            workspace = tomllib.load(handle).get("workspace") or {}
        except tomllib.TOMLDecodeError as error:
            raise CoverageError(f"Cargo.toml: invalid TOML: {error}") from error

    explicit: list[str] = []
    for entry in workspace.get("members") or []:
        explicit.extend(expand_member(root, entry))

    excluded: list[str] = []
    for entry in workspace.get("exclude") or []:
        excluded.extend(expand_member(root, entry))

    keep = [item for item in explicit if item not in set(excluded)]
    missing = [
        item
        for item in keep
        if not (root / item / "Cargo.toml").is_file()
    ]
    return keep, missing, excluded


def read_manifests(root: Path) -> list[dict]:
    manifests = []
    for path in discover_manifests(root):
        relative = path.relative_to(root).as_posix()
        with path.open("rb") as handle:
            try:
                data = tomllib.load(handle)
            except tomllib.TOMLDecodeError as error:
                raise CoverageError(f"{relative}: invalid TOML: {error}") from error
        for key in ("id", "root", "crates"):
            if key not in data:
                raise CoverageError(f"{relative}: missing required key {key!r}")
        data["manifest"] = relative
        manifests.append(data)
    return manifests


def analyze(root: Path) -> dict:
    members, missing_members, excluded = read_workspace_members(root)
    manifests = read_manifests(root)
    member_set = set(members)

    implicit = path_dependency_members(root, members)
    implicit.discard(".")
    all_members = sorted(member_set | implicit)

    owners: dict[str, str] = {}
    duplicates: list[tuple[str, str, str]] = []
    declared_crates: list[tuple[str, str, str]] = []
    for manifest in manifests:
        for crate in manifest["crates"]:
            declared_crates.append((normalize(crate), manifest["id"], manifest["manifest"]))
            owner = owners.get(normalize(crate))
            if owner is not None:
                duplicates.append((normalize(crate), owner, manifest["id"]))
            else:
                owners[normalize(crate)] = manifest["id"]

    dangling = sorted(
        f"{crate} (declared by {owner})"
        for crate, owner, _ in declared_crates
        if not (root / crate / "Cargo.toml").is_file()
    )
    not_member = sorted(
        f"{crate} (declared by {owner})"
        for crate, owner, _ in declared_crates
        if crate not in member_set and crate not in implicit
    )

    covered = set(owners) & set(all_members)
    unknown = sorted(set(all_members) - set(owners))

    # Nested capabilities: a manifest whose root sits strictly inside another
    # manifest's root. `intelligence` (root features/coding) is nested inside
    # `features` (root features); AGENTS.md warns that ignoring nesting yields a
    # short crate count.
    roots = [(normalize(m["root"]), m["id"], m["manifest"]) for m in manifests]
    nested: list[str] = []
    for root_value, capability_id, _ in roots:
        parents = [
            other_id
            for other_root, other_id, _ in roots
            if other_root != root_value and root_value.startswith(f"{other_root}/")
        ]
        if parents:
            nested.append(f"{capability_id} (root {root_value}, inside {', '.join(sorted(parents))})")
    nested.sort()
    nested_ids = {entry.split(" ", 1)[0] for entry in nested}
    nested_crates = sorted(
        crate for crate, owner, _ in declared_crates if owner in nested_ids
    )

    # Roots are not unique: apps/desktop, apps/host and apps/supervisor all
    # declare root = "apps". A lookup keyed by root would be ambiguous.
    root_owners: dict[str, list[str]] = {}
    for root_value, capability_id, _ in roots:
        root_owners.setdefault(root_value, []).append(capability_id)
    shared_roots = {
        value: sorted(ids) for value, ids in sorted(root_owners.items()) if len(ids) > 1
    }

    baseline = load_baseline(root)
    exemptions = baseline.get("exemptions", {})

    missing_from_baseline = sorted(
        crate for crate in unknown if crate not in exemptions
    )
    stale_baseline = sorted(
        f"{crate}: {reasons}"
        for crate, reasons in exemptions.items()
        if crate not in unknown
    )
    unreviewed_exemptions = sorted(
        crate
        for crate, reasons in exemptions.items()
        if crate in unknown and reasons not in DEFAULT_EXEMPTION_REASONS.values()
    )

    violations = (
        missing_from_baseline
        + dangling
        + not_member
        + stale_baseline
        + duplicates
        + missing_members
        + [f"unreviewed exemption: {item}" for item in unreviewed_exemptions]
    )

    return {
        "workspace_members": len(all_members),
        "declared_members": len(member_set),
        "implicit_path_dep_members": sorted(implicit),
        "manifest_count": len(manifests),
        "declared_crate_count": len(declared_crates),
        "covered_members": len(covered),
        "unknown_capability_count": len(unknown),
        "unknown_members": unknown,
        "new_unknown_members": missing_from_baseline,
        "dangling_crate_count": len(dangling),
        "dangling_crates": dangling,
        "not_member_crate_count": len(not_member),
        "not_member_crates": not_member,
        "nested_capability_count": len(nested),
        "nested_capabilities": nested,
        "nested_crate_count": len(nested_crates),
        "nested_crates": nested_crates,
        "flat_crate_count": len(declared_crates) - len(nested_crates),
        "shared_roots": shared_roots,
        "duplicate_crate_owners": [
            f"{crate}: {first} and {second}" for crate, first, second in sorted(duplicates)
        ],
        "missing_member_paths": missing_members,
        "excluded_paths": excluded,
        "stale_baseline": stale_baseline,
        "unreviewed_exemptions": unreviewed_exemptions,
        "ok": not violations,
        "violations": violations,
    }


def load_baseline(root: Path) -> dict:
    path = root / BASELINE_RELATIVE
    if not path.is_file():
        raise CoverageError(
            f"{BASELINE_RELATIVE.as_posix()} is missing; without it every "
            "member without a capability is undeclared and the gate cannot "
            "tell a known exemption from a new gap"
        )
    with path.open("rb") as handle:
        try:
            return json.loads(handle.read().decode("utf-8"))
        except (UnicodeDecodeError, json.JSONDecodeError) as error:
            raise CoverageError(
                f"{BASELINE_RELATIVE.as_posix()}: invalid JSON: {error}"
            ) from error


def render(report: dict) -> str:
    lines = [
        "[capability-coverage] workspace members : "
        f"{report['workspace_members']} "
        f"({report['declared_members']} declared in [workspace] members, "
        f"{len(report['implicit_path_dep_members'])} implicit path deps)",
        "[capability-coverage] manifests         : "
        f"{report['manifest_count']} "
        f"({report['declared_crate_count']} crate refs)",
        "[capability-coverage] covered members   : "
        f"{report['covered_members']}/{report['workspace_members']}",
        "[capability-coverage] unknown capability count : "
        f"{report['unknown_capability_count']} "
        f"(baseline-exempt; a new one is a violation)",
    ]
    new_unknown = set(report["new_unknown_members"])
    for crate in report["unknown_members"]:
        # Label by status, not by membership of the unknown set: a member that
        # is NOT in the baseline is a violation, and printing it as "exempt"
        # would read as a pass on the very line that reports the failure.
        label = "UNKNOWN " if crate in new_unknown else "exempt  "
        lines.append(f"    {label} {crate}")
    lines.append(
        "[capability-coverage] nested capabilities : "
        f"{report['nested_capability_count']} "
        f"({report['nested_crate_count']} crates; ignoring them reports "
        f"{report['flat_crate_count']}/{report['declared_crate_count']})"
    )
    for entry in report["nested_capabilities"]:
        lines.append(f"    nested  {entry}")
    if report["shared_roots"]:
        for value, ids in report["shared_roots"].items():
            lines.append(
                f"[capability-coverage] shared root      : {value} -> "
                f"{', '.join(ids)} (root does not key a capability)"
            )
    for crate in report["dangling_crates"]:
        lines.append(f"[capability-coverage] DANGLING         : {crate}")
    for crate in report["not_member_crates"]:
        lines.append(f"[capability-coverage] NOT-A-MEMBER     : {crate}")
    for entry in report["duplicate_crate_owners"]:
        lines.append(f"[capability-coverage] DUPLICATE OWNER  : {entry}")
    for entry in report["stale_baseline"]:
        lines.append(f"[capability-coverage] STALE BASELINE   : {entry}")
    for entry in report["missing_member_paths"]:
        lines.append(f"[capability-coverage] MISSING MEMBER   : {entry}")
    for entry in report["unreviewed_exemptions"]:
        lines.append(f"[capability-coverage] UNREVIEWED       : {entry}")

    if report["ok"]:
        lines.append(
            "[capability-coverage] OK: every workspace member is either "
            "declared by a CAPABILITY.toml or exempted in "
            f"{BASELINE_RELATIVE.as_posix()}"
        )
    else:
        lines.append(
            f"[capability-coverage] FAIL: {len(report['violations'])} violation(s)"
        )
    return "\n".join(lines)


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description="Workspace/capability coverage gate.")
    parser.add_argument("--json", action="store_true", help="emit the report as JSON")
    parser.add_argument(
        "--root",
        default=None,
        help="repository root to inspect (default: the checkout this script lives in)",
    )
    parser.add_argument(
        "--explain-exemption",
        metavar="CRATE",
        default=None,
        help="print why a crate is exempt, then exit",
    )
    args = parser.parse_args(argv)

    root = Path(args.root).resolve() if args.root else repo_root()

    if args.explain_exemption:
        crate = normalize(args.explain_exemption)
        baseline = load_baseline(root)
        reason = baseline.get("exemptions", {}).get(crate)
        if reason is None:
            print(f"{crate}: not exempt", file=sys.stderr)
            return 1
        print(f"{crate}: {reason}")
        return 0

    try:
        report = analyze(root)
    except CoverageError as error:
        print(f"error: {error}", file=sys.stderr)
        return 1

    if args.json:
        print(json.dumps(report, indent=2, sort_keys=True, ensure_ascii=False))
    else:
        print(render(report))
    return 0 if report["ok"] else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))