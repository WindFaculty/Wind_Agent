"""Mutation tests for scripts/check-capability-coverage.py (P2.3).

A guard that has only ever been seen green is a guard with an untested red
direction. These tests build a fixture tree that mirrors the real repository's
shape -- the real root `Cargo.toml`, the real 20 `CAPABILITY.toml` files and the
real baseline, plus a stub `Cargo.toml` per crate -- then contaminate it one way
at a time and assert the gate exits non-zero with the matching marker.

The fixture is faithful on purpose: the point of the nested-capability and
shared-root reporting is the real layout (`intelligence` inside `features`,
three manifests sharing `root = "apps"`), and a hand-written toy tree would
test the script against a shape it never meets.

No network, no cargo, no built tree -- stdlib only, like the gate itself.
"""

from __future__ import annotations

import json
import re
import shutil
import subprocess
import sys
import tomllib
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[2]
GATE = ROOT / "scripts" / "check-capability-coverage.py"
BASELINE_RELATIVE = Path("docs/architecture/capability-coverage-baseline.json")
SKIP_DIRS = {".claude", "target", "spikes", "artifacts"}


def run_gate(root: Path) -> tuple[int, str]:
    proc = subprocess.run(
        [sys.executable, str(GATE), "--root", str(root)],
        capture_output=True,
        text=True,
    )
    return proc.returncode, proc.stdout + proc.stderr


def build_fixture(dest: Path) -> None:
    """Copy the real manifests and baseline, stub one Cargo.toml per crate."""
    if dest.exists():
        shutil.rmtree(dest)
    dest.mkdir(parents=True)

    shutil.copy2(ROOT / "Cargo.toml", dest / "Cargo.toml")
    (dest / BASELINE_RELATIVE.parent).mkdir(parents=True, exist_ok=True)
    shutil.copy2(ROOT / BASELINE_RELATIVE, dest / BASELINE_RELATIVE)

    crates: set[str] = set()
    for manifest in sorted(ROOT.rglob("CAPABILITY.toml")):
        relative = manifest.relative_to(ROOT)
        if any(part in SKIP_DIRS for part in relative.parts):
            continue
        target = dest / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(manifest, target)
        crates.update(tomllib.load(manifest.open("rb"))["crates"])

    with (ROOT / "Cargo.toml").open("rb") as handle:
        crates.update(tomllib.load(handle)["workspace"]["members"])

    for crate in crates:
        crate_dir = dest / crate
        crate_dir.mkdir(parents=True, exist_ok=True)
        (crate_dir / "Cargo.toml").write_text(
            f'[package]\nname = "{crate.rsplit("/", 1)[-1]}"\n'
            'version = "0.1.0"\nedition = "2021"\n',
            encoding="utf-8",
        )


def add_crate(root: Path, path: str) -> None:
    crate_dir = root / path
    crate_dir.mkdir(parents=True, exist_ok=True)
    (crate_dir / "Cargo.toml").write_text(
        f'[package]\nname = "{path.rsplit("/", 1)[-1]}"\nversion = "0.1.0"\nedition = "2021"\n',
        encoding="utf-8",
    )


def append_member(root: Path, entry: str) -> None:
    manifest = root / "Cargo.toml"
    text = manifest.read_text(encoding="utf-8")
    text = text.replace(
        "]\n\n[workspace.package]", f'    "{entry}",\n]\n\n[workspace.package]', 1
    )
    manifest.write_text(text, encoding="utf-8")


def edit_baseline(root: Path, mutate) -> None:
    path = root / BASELINE_RELATIVE
    data = json.loads(path.read_text(encoding="utf-8"))
    mutate(data)
    path.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")


def add_crate_to_manifest(root: Path, manifest_rel: str, crate: str) -> None:
    manifest = root / manifest_rel
    text = manifest.read_text(encoding="utf-8")
    first = tomllib.load(manifest.open("rb"))["crates"][0]
    text = text.replace(f'"{first}"', f'"{first}", "{crate}"', 1)
    manifest.write_text(text, encoding="utf-8")


@pytest.fixture
def tree(tmp_path: Path) -> Path:
    root = tmp_path / "repo"
    build_fixture(root)
    return root


def test_fixture_reproduces_the_clean_tree(tree: Path) -> None:
    """The unmutated fixture must be GREEN, or every red case below is noise."""
    code, output = run_gate(tree)
    assert code == 0, output


def test_gate_is_green_on_the_real_checkout() -> None:
    code, output = run_gate(ROOT)
    assert code == 0, output
    assert "OK: every workspace member" in output


def test_gate_needs_no_built_tree() -> None:
    """A guard that requires a build cannot run on a clean CI checkout."""
    source = GATE.read_text(encoding="utf-8")
    for forbidden in ("subprocess", "os.system", "shutil.which"):
        assert forbidden not in source, f"gate must not shell out via {forbidden}"


def test_new_workspace_member_without_a_capability_is_red(tree: Path) -> None:
    add_crate(tree, "core/kernel/wind-newthing")
    append_member(tree, "core/kernel/wind-newthing")
    code, output = run_gate(tree)
    assert code != 0
    assert "core/kernel/wind-newthing" in output
    assert "UNKNOWN" in output


def test_dangling_manifest_crate_reference_is_red(tree: Path) -> None:
    add_crate_to_manifest(tree, "core/kernel/CAPABILITY.toml", "core/kernel/wind-ghost")
    code, output = run_gate(tree)
    assert code != 0
    assert "DANGLING" in output


def test_manifest_claiming_a_non_member_crate_is_red(tree: Path) -> None:
    add_crate(tree, "core/kernel/wind-orphan")
    add_crate_to_manifest(tree, "core/kernel/CAPABILITY.toml", "core/kernel/wind-orphan")
    code, output = run_gate(tree)
    assert code != 0
    assert "NOT-A-MEMBER" in output


def test_two_manifests_claiming_one_crate_is_red(tree: Path) -> None:
    add_crate_to_manifest(tree, "agent/CAPABILITY.toml", "agent/session/wind-session")
    code, output = run_gate(tree)
    assert code != 0
    assert "DUPLICATE OWNER" in output


def test_member_path_that_is_not_a_crate_is_red(tree: Path) -> None:
    append_member(tree, "core/kernel/wind-absent")
    code, output = run_gate(tree)
    assert code != 0
    assert "MISSING MEMBER" in output


def test_stale_baseline_entry_is_red(tree: Path) -> None:
    """An exemption that stopped applying must be removed, not left to rot."""
    edit_baseline(
        tree,
        lambda data: data["exemptions"].update({"core/kernel/wind-kernel": "no longer true"}),
    )
    code, output = run_gate(tree)
    assert code != 0
    assert "STALE BASELINE" in output


def test_exemption_with_an_unreviewed_reason_is_red(tree: Path) -> None:
    edit_baseline(tree, lambda data: data["exemptions"].update({"apps/cli": "because"}))
    code, output = run_gate(tree)
    assert code != 0
    assert "UNREVIEWED" in output


def test_implicit_path_dependency_member_is_counted(tree: Path) -> None:
    """Cargo makes a `path` dependency a member even if `members` omits it."""
    add_crate(tree, "core/kernel/wind-sneaky")
    host = tree / "core/kernel/wind-kernel/Cargo.toml"
    host.write_text(
        host.read_text(encoding="utf-8")
        + '\n[dependencies]\nwind-sneaky = { path = "../wind-sneaky" }\n',
        encoding="utf-8",
    )
    code, output = run_gate(tree)
    assert code != 0
    assert "wind-sneaky" in output
    assert "1 implicit path deps" in output


def test_missing_baseline_is_red_rather_than_silently_green(tree: Path) -> None:
    (tree / BASELINE_RELATIVE).unlink()
    code, output = run_gate(tree)
    assert code != 0
    assert "is missing" in output


def test_nested_capabilities_are_reported_not_flat_counted(tree: Path) -> None:
    """AGENTS.md warns that ignoring nested capabilities undercounts crates."""
    code, output = run_gate(tree)
    assert code == 0, output
    match = re.search(
        r"nested capabilities : (\d+) \((\d+) crates; ignoring them reports (\d+)/(\d+)\)",
        output,
    )
    assert match, output
    nested, nested_crates, flat, covered = map(int, match.groups())
    assert nested > 0 and nested_crates > 0
    assert flat + nested_crates == covered
    assert "intelligence (root features/coding, inside features)" in output


def test_shared_root_is_reported(tree: Path) -> None:
    """Three manifests declare root = "apps", so root cannot key a lookup."""
    code, output = run_gate(tree)
    assert code == 0, output
    assert "shared root      : apps -> desktop, host, supervisor" in output


def test_explain_exemption_answers_for_a_known_crate(tree: Path) -> None:
    proc = subprocess.run(
        [sys.executable, str(GATE), "--root", str(tree), "--explain-exemption", "apps/cli"],
        capture_output=True,
        text=True,
    )
    assert proc.returncode == 0, proc.stdout + proc.stderr
    assert "apps/cli:" in proc.stdout


def test_explain_exemption_fails_for_an_unknown_crate(tree: Path) -> None:
    proc = subprocess.run(
        [
            sys.executable,
            str(GATE),
            "--root",
            str(tree),
            "--explain-exemption",
            "core/kernel/wind-kernel",
        ],
        capture_output=True,
        text=True,
    )
    assert proc.returncode != 0
    assert "not exempt" in proc.stdout + proc.stderr
