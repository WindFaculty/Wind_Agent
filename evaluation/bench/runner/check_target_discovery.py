#!/usr/bin/env python3
"""Prove the dead-target filter cannot silently reshape the measurement.

THE INVARIANT
-------------
`adapters_runner` measures a suite by running prebuilt test binaries and
assigning slices of them to tasks. Deleting a test file does not delete what
cargo already built: `target/debug/deps/<name>-<hash>.{d,exe,pdb}` survive, and
a depfile-stem scan cannot tell those from a live target. Counting one adds a
target that is no longer in the suite, which shifts the whole task -> target
partition -- and moves the red task without any code changing.

That is not hypothetical. It happened here: a scratch probe test built by a
verification sub-agent was deleted from the source tree, its `.exe` stayed in
`deps/`, and the benchmark kept reporting `0.969697` for a reason that had
nothing to do with the code under test.

WHY IT NEEDS A TEST
-------------------
A filter that has only ever agreed with the happy path is a comment, not a
filter. So both directions are asserted here, on a synthetic fixture, without
building anything:

  live targets only        -> every target kept, count unchanged
  dead target present      -> it is dropped, count does not grow
  repo_root not resolvable -> nothing is dropped (fail-safe, never a guess)

The third row matters as much as the second: a filter that dropped targets
because it could not locate their sources would shrink the denominator and
quietly inflate the score.

Run: python evaluation/bench/runner/check_target_discovery.py
"""

import os
import shutil
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import adapters_runner  # noqa: E402

FAILURES: list[str] = []


def check(label: str, condition: bool, detail: str = "") -> None:
    status = "ok  " if condition else "FAIL"
    print(f"  [{status}] {label}" + (f" -- {detail}" if detail else ""))
    if not condition:
        FAILURES.append(label)


def check_staleness(work_parent: Path, crate_tests: Path) -> None:
    """The staleness bound must be per target, and must still catch `src/`.

    The guard this replaces compared every binary against the newest `.rs` in
    the WHOLE crate. That refused `p21_acceptance` after an edit to
    `windows_sandbox.rs` -- a file its own depfile proves it does not link --
    which forced a 34-target rebuild per edit and taught nothing.

    Replacing it with a depfile-only check would be worse in the other
    direction: cargo writes only the target's own test source into an
    integration depfile, so `src/` edits would stop invalidating anything.
    Both scopes are therefore required, and all four outcomes are asserted:

      binary older than src/            -> stale (shared bound still works)
      binary older than its own test     -> stale (per-target bound works)
      binary older than a SIBLING test   -> fresh (the false positive is gone)
      binary older, depfile unreadable   -> stale (fail-safe, never weaker)

    Three properties of the fixture below are load-bearing, and each of them
    was wrong in the first version, which made a check pass for the wrong
    reason:

    * every `build()` gets its OWN stem. Reusing one stem leaves the previous
      call's `.d` on disk, so "depfile unreadable" silently becomes "depfile
      readable" and the fallback branch is never taken.
    * `shared` is recomputed AFTER the utimes. It is a snapshot of a real
      directory, so computing it once before touching any mtime tests a bound
      that the fixture has since moved out from under.
    * the binary's mtime is a parameter, not derived from a source mtime.
      Setting `exe = own_source - 10` makes "fresh" unrepresentable by
      construction: a binary older than its own source is stale by definition,
      so the sibling case could only ever fail.
    """
    print("\nstaleness bound")
    root = work_parent / "staleness"
    crate = root / "crate"
    src = crate / "src"
    tests = crate / crate_tests
    deps = root / "deps"
    for d in (src, tests, deps):
        d.mkdir(parents=True, exist_ok=True)
    (src / "lib.rs").write_text("// lib\n", encoding="utf-8")
    (crate / "Cargo.toml").write_text("[package]\nname='x'\n", encoding="utf-8")
    for name in ("me", "sibling"):
        (tests / f"{name}.rs").write_text("// test\n", encoding="utf-8")

    now = 2_000_000_000  # ages are seconds-since-epoch; larger = newer
    # The manifest is an input to the shared bound, so pin it well into the
    # past: left at "now", it would tie with lib.rs in cases 1 and 4 and make
    # which file won the max() an accident of tie-breaking.
    os.utime(crate / "Cargo.toml", (now - 9000, now - 9000))

    stem_seq = 0

    def build(
        target: str, *, lib_age: int, own_age: int, sibling_age: int, exe_age: int, depfile: bool = True
    ) -> Path:
        nonlocal stem_seq
        stem_seq += 1
        stem = f"{target}-{stem_seq:016x}"
        os.utime(src / "lib.rs", (lib_age, lib_age))
        os.utime(tests / f"{target}.rs", (own_age, own_age))
        os.utime(tests / "sibling.rs", (sibling_age, sibling_age))
        exe = deps / f"{stem}.exe"
        exe.touch()
        os.utime(exe, (exe_age, exe_age))
        if depfile:
            (deps / f"{stem}.d").write_text(
                f"{root}\\target\\debug\\deps\\{stem}.d: "
                f"crate\\{crate_tests}\\{target}.rs\n",
                encoding="utf-8",
            )
        return exe

    def bound_for(exe: Path) -> tuple[float, Path, str]:
        # Recomputed here, not cached: it reads real mtimes off disk.
        return adapters_runner.staleness_bound(
            exe, crate, root, adapters_runner.newest_shared_input(crate)
        )

    # 1. src/ edited after the build -> stale, via the shared bound. The scope
    #    is asserted, not just the verdict: without it this check also passes
    #    when the own-depfile branch happens to catch it, proving nothing about
    #    `src/`.
    exe = build("me", lib_age=now, own_age=now - 1000, sibling_age=now - 1000, exe_age=now - 2000)
    bound = bound_for(exe)
    check(
        "src/ edit still marks a target stale",
        exe.stat().st_mtime < bound[0] and "shared" in bound[2],
        f"scope={bound[2]} bound={bound[1].name}",
    )

    # 2. The target's OWN test edited after the build -> stale, per target.
    exe = build("me", lib_age=now - 5000, own_age=now, sibling_age=now - 5000, exe_age=now - 2000)
    bound = bound_for(exe)
    check(
        "the target's own test edit marks it stale",
        exe.stat().st_mtime < bound[0] and bound[2] == "own depfile",
        f"scope={bound[2]} bound={bound[1].name}",
    )

    # 3. Only a SIBLING test is newer -> the target is fresh. This is the case
    #    the crate-wide bound got wrong, and the whole reason for the change.
    exe = build("me", lib_age=now - 5000, own_age=now - 5000, sibling_age=now, exe_age=now - 2000)
    bound = bound_for(exe)
    check(
        "a SIBLING test's newer mtime does NOT mark it stale",
        exe.stat().st_mtime >= bound[0],
        f"scope={bound[2]} bound={bound[1].name} exe={exe.stat().st_mtime:.0f} bound={bound[0]:.0f}",
    )

    # 4. Depfile gone -> fall back to the whole-crate bound, still refuse.
    exe = build(
        "me", lib_age=now, own_age=now - 5000, sibling_age=now - 5000, exe_age=now - 2000, depfile=False
    )
    bound = bound_for(exe)
    check(
        "an unreadable depfile falls back to the crate-wide bound (fail-safe)",
        "fallback" in bound[2] and exe.stat().st_mtime < bound[0],
        f"scope={bound[2]} bound={bound[1].name}",
    )

    # 5. depfile_sources must report ignorance as None, never as [].
    check(
        "an unreadable depfile yields None, not an empty list",
        adapters_runner.depfile_sources(exe, root) is None,
        "None means 'cannot tell'; [] would read as 'depends on nothing'",
    )

    # 6. The fallback must never be WEAKER than the fast path -- it is only
    #    allowed to be stricter. Give it the one input the fast path ignores: a
    #    SIBLING test newer than the binary. Per-target must then be OLDER than
    #    the fallback, which is the whole shape of "fail-safe = noisier, never
    #    quieter". (With every input the same age the two merely tie, which
    #    would prove nothing about superset-ness.)
    exe = build("me", lib_age=now - 5000, own_age=now - 5000, sibling_age=now, exe_age=now - 2000)
    shared = adapters_runner.newest_shared_input(crate)
    per_target = adapters_runner.staleness_bound(exe, crate, root, shared)[0]
    (deps / f"{exe.stem}.d").unlink()
    fallback = adapters_runner.staleness_bound(exe, crate, root, shared)[0]
    check(
        "the depfile-less bound is never looser than the depfile bound",
        fallback > per_target,
        f"per-target={per_target:.0f} fallback={fallback:.0f} "
        f"(delta={fallback - per_target:.0f}; equal would mean the two bounds are unrelated)",
    )

    # 7. The SECOND producer of `None`, pinned. `depfile_sources` has two ways
    #    to say "I cannot tell": the `except OSError` branch (file absent or
    #    unreadable) and `return sources or None` (file READ fine, but no token
    #    in it matched this crate's path marker). Assertion 5 only exercises
    #    the first. Changing the second to `return sources` kept the whole
    #    suite green -- an unpinned branch in a guard is a comment, so it gets
    #    its own case here: a depfile that parses, names nothing of ours, and
    #    must still report ignorance rather than "depends on nothing".
    ghost_stem = "me-0000000000000fff"
    (deps / f"{ghost_stem}.d").write_text(
        f"{root}\\target\\debug\\deps\\{ghost_stem}.d: "
        f"some\\other\\crate\\lib.rs src\\main.rs\n",
        encoding="utf-8",
    )
    check(
        "a depfile naming no source of ours ALSO yields None, not []",
        adapters_runner.depfile_sources(deps / f"{ghost_stem}.exe", root) is None,
        "both producers of 'cannot tell' must be pinned; pinning one leaves the "
        "other free to regress",
    )


def report_real_tree(crate_tests: Path) -> None:
    """Print how the REAL target dir looks. Never fails the run.

    This is context for the reader, not a check. Everything this file asserts
    runs against a synthetic fixture, so requiring a built `target/debug/deps`
    would make the guard fail in a clean checkout for no reason other than the
    absence of a number nobody asserted on. Reporting "not built" is honest;
    exiting 1 there would be a red CI that means nothing.

    `adapters_targets` raises when the directory is absent (by design -- the
    runner must never build), so the directory is probed before calling it.
    """
    deps = Path("target/debug/deps")
    if not deps.is_dir():
        print("real target dir: not built (nothing to report; checks below use a fixture)\n")
        return
    if not crate_tests.is_dir():
        print(f"real target dir: {len(list(deps.glob('*.d')))} depfile(s), but {crate_tests} is absent\n")
        return
    try:
        found = adapters_runner.adapters_targets(deps, Path("."))
    except adapters_runner.RunnerError as exc:
        print(f"real target dir: cannot enumerate -- {exc}\n")
        return
    print(f"real target dir: {len(found)} live target(s)\n")


def main() -> int:
    """The fixture is a throwaway directory, never the real target/deps."""
    crate_tests = Path(adapters_runner.ADAPTERS_TESTS_DIR)
    report_real_tree(crate_tests)

    work = Path(tempfile.mkdtemp(prefix="windagent-target-probe-"))
    try:
        deps = work / "deps"
        deps.mkdir()
        tests = work / crate_tests
        tests.mkdir(parents=True)

        # Two live integration-test targets and one whose source is gone.
        for name, source_exists in (
            ("live_one", True),
            ("live_two", True),
            ("ghost", False),
        ):
            stem = f"{name}-0123456789abcdef"
            source = tests / f"{name}.rs"
            if source_exists:
                source.write_text("// live\n", encoding="utf-8")
            (deps / f"{stem}.d").write_text(
                f"C:\\repo\\target\\debug\\deps\\{stem}.d: "
                f"C:\\repo\\infrastructure\\adapters\\wind-adapters\\tests\\{name}.rs\n",
                encoding="utf-8",
            )
            (deps / f"{stem}.exe").touch()

        found = adapters_runner.adapters_targets(deps, work)
        print(f"fixture: 3 built target(s), 2 with a live source\n")

        check(
            "live sources are kept",
            {"live_one", "live_two"} <= set(found),
            f"got {sorted(found)}",
        )
        check(
            "a target whose .rs was deleted is dropped",
            "ghost" not in found,
            "otherwise the partition shifts and X moves for no code change",
        )
        check(
            "count is 2, not 3",
            len(found) == 2,
            f"got {len(found)}",
        )

        # Fail-safe: with no resolvable source dir the filter must stand down
        # rather than drop on a guess.
        safe = adapters_runner.adapters_targets(deps, None)
        check(
            "unresolvable repo_root keeps every target (fail-safe)",
            set(safe) == {"live_one", "live_two", "ghost"},
            f"got {sorted(safe)}",
        )
        check(
            "fail-safe path really keeps 3",
            len(safe) == 3,
            f"got {len(safe)}",
        )
        check_staleness(work, crate_tests)
    finally:
        shutil.rmtree(work, ignore_errors=True)

    print()
    if FAILURES:
        print(f"FAILED: {len(FAILURES)} check(s) -- " + "; ".join(FAILURES))
        return 1
    print("ok: the dead-target filter cannot reshape the measurement")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())