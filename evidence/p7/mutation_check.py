#!/usr/bin/env python3
"""Mutation ritual for check_manifest_contract.py.

Each mutation breaks ONE thing in manifest.py (or run_bench.py), re-runs the
guard, and requires it to go RED. A check that has only ever been seen green is
not evidence that it can fail.

Run:  PYTHONIOENCODING=utf-8 python evidence/p7/mutation_check.py

Deliberately restores the original file after every mutation, including on
failure, so a red run never leaves the tree mutated.
"""
from __future__ import annotations

import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
MANIFEST = REPO / "evaluation" / "bench" / "manifest.py"
GUARD = REPO / "evaluation" / "bench" / "runner" / "check_manifest_contract.py"

# (label, file, original snippet, replacement snippet)
MUTATIONS = [
    (
        "M1: drop a field from PINNED_FIELDS",
        MANIFEST,
        '    "retry_allowance",\n',
        "",
    ),
    (
        "M2: return a bare None instead of unknown(impact)",
        MANIFEST,
        "    text = (impact or \"\").strip()\n    if not text:\n"
        "        raise ValueError(\"an UNKNOWN must state its impact; an empty impact is not a statement\")\n"
        "    return {\"state\": UNKNOWN, \"value\": None, \"impact\": text}",
        "    return {\"state\": DECLARED, \"value\": None}",
    ),
    (
        "M3: remove the UNKNOWN-on-one-side branch from compare_manifests",
        MANIFEST,
        "        if l_unknown or r_unknown:\n            unknown_one.append(field)\n",
        "        if False:\n            unknown_one.append(field)\n",
    ),
    (
        "M4: make DESCRIPTIVE fields block",
        MANIFEST,
        "        if cls == DESCRIPTIVE:\n            # Recorded for the report, never allowed to decide the verdict.\n            continue\n",
        "",
    ),
    (
        "M6: emit a constant config_digest",
        MANIFEST,
        '    canonical = json.dumps(payload, sort_keys=True, ensure_ascii=False, separators=(",", ":"))\n'
        '    return known("sha256:" + hashlib.sha256(canonical.encode("utf-8")).hexdigest())',
        '    return known("sha256:0000000000000000000000000000000000000000000000000000000000000000")',
    ),
    (
        "M7: withhold the digest only for some fields (partial-gap leak)",
        MANIFEST,
        "    if gaps:",
        "    if gaps and 'oracle_version' not in gaps:",
    ),
    (
        "M8: let a LIMITING difference be silently ignored",
        MANIFEST,
        "            (blocking if cls == BLOCKING else limitations).append(note)\n\n    if blocking:",
        "            (blocking if cls == BLOCKING else []).append(note)\n\n    if blocking:",
    ),
    (
        "M9: conflate UNKNOWN-on-both-sides with UNKNOWN-on-one-side",
        MANIFEST,
        "        if l_unknown and r_unknown:\n            unknown_both.append(field)\n            continue\n",
        "        if l_unknown and r_unknown:\n            unknown_one.append(field)\n            continue\n",
    ),
]

# M5 needs the RUNNER mutated, not manifest.py: the payload the candidate agent
# receives. Adding a settings key there would leak run conditions (and invite an
# oracle key) into the agent and silently invalidate every score.
PAYLOAD_MUTATION = (
    "M5: add a manifest key to the agent payload",
    REPO / "evaluation" / "bench" / "run_bench.py",
    '            "provider": provider,\n        }\n        result["provider_invocations"] += 1',
    '            "provider": provider,\n            "mode": "A",\n        }\n        result["provider_invocations"] += 1',
)


def run_guard() -> tuple[int, str]:
    proc = subprocess.run(
        [sys.executable, str(GUARD)],
        capture_output=True, text=True, encoding="utf-8",
        cwd=str(REPO), timeout=1800,
        env={**__import__("os").environ, "PYTHONIOENCODING": "utf-8"},
    )
    return proc.returncode, proc.stdout + proc.stderr


def main() -> int:
    results = []
    for label, path, old, new in list(MUTATIONS) + [PAYLOAD_MUTATION]:
        original = path.read_text(encoding="utf-8")
        if old not in original:
            results.append((label, "SKIP", f"anchor not found in {path.name}; mutation not applied"))
            print(f"[SKIP] {label}: anchor not found in {path.name}")
            continue
        try:
            path.write_text(original.replace(old, new, 1), encoding="utf-8")
            rc, out = run_guard()
            if rc == 0:
                results.append((label, "NOT-CAUGHT", "guard stayed green -- the check is vacuous"))
                print(f"[NOT-CAUGHT] {label}: guard exited 0")
            else:
                fails = [ln for ln in out.splitlines() if ln.startswith("[FAIL]")]
                why = fails[0][:110] if fails else "(no [FAIL] line; nonzero for another reason)"
                results.append((label, "caught", why))
                print(f"[caught   ] {label}: {why}")
        finally:
            path.write_text(original, encoding="utf-8")

    print()
    bad = [r for r in results if r[1] != "caught"]
    for label, status, why in results:
        print(f"  {status:12} {label}")
        if status != "caught":
            print(f"               {why}")
    if bad:
        print(f"\nFAILED: {len(bad)} mutation(s) not caught")
        return 1
    print(f"\nok: all {len(results)} mutations turned the guard red")
    return 0


if __name__ == "__main__":
    sys.exit(main())