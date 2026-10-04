#!/usr/bin/env python3
"""Prove the pinned run manifest records what it claims, and refuses what it cannot.

The roadmap pins a run manifest as a precondition for any parity claim
(`docs/roadmap/WIND_AGENT_V2.md:421-427`) and requires that an unknown revision or
setting be recorded as UNKNOWN *with its impact*. Two rules make this guard
worth having:

1. **Never omitted, never null, never 0.** A field that is absent, null, or 0 is
   indistinguishable from a field nobody remembered to record, or from a real
   measurement of nothing. This repo separates an empty 0 from a real 0
   everywhere else; a manifest is where that is easiest to lose.
2. **No equivalence claim without proof.** `compare_manifests` is not a
   recorder. A pair may only be differenced when the recorded evidence supports
   it, and when it does not, the verdict must name the field responsible.

Every assertion here runs BOTH directions -- the refusal must fire, and the
healthy path must NOT fire. A rule with only a red case cannot tell a working
check from one that refuses everything, and the latter is green in CI forever.

The final assertion is the anti-"wired to nothing" one: it runs the harness end
to end and reads the EMITTED json. Every unit test above would still pass if
`manifest.py` were perfect and `run_bench.py` never called it.

Stdlib only. No network, no model provider, no credential: the agent is a canary
that counts its own invocations, exactly as in `check_harness_contract.py`.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
BENCH = HERE.parent
REPO = BENCH.parents[1]
sys.path.insert(0, str(BENCH))

import manifest  # noqa: E402  (path is set above; this is the module under test)

TASKS_DIR = REPO / "evaluation" / "tasks"

CANARY = '''#!/usr/bin/env python3
"""Counts its own invocations and records the payload keys it was handed."""
import json, os, sys

payload = json.loads(sys.stdin.read() or "{}")
with open(os.environ["CANARY_LOG"], "a", encoding="utf-8") as fh:
    fh.write(json.dumps(sorted(payload.keys())) + "\\n")
json.dump({"passed": True, "score_kind": "synthetic_canary",
           "is_model_measurement": False,
           "manifest": {"timeout": 120, "retry_allowance": 3,
                        "context_limit": 2048}}, sys.stdout)
'''


def run_harness(out: Path, canary_log: Path, *, arm: str | None,
                extra: list[str] | None = None) -> tuple[int, str, Path]:
    """Drive the real harness with a canary agent. No provider, no network.

    `arm=None` means an ORACLE-ONLY run, which must NOT pass --agent-cmd: the
    harness refuses --no-arm on a run that measured an agent (it is the XOR rule
    at run_bench.py:2236, re-derived after the edit). Supplying both made
    this helper's first oracle-only attempt run the canary anyway and exit 5 --
    the guard was measuring its own mistake.
    """
    env = dict(os.environ)
    env["CANARY_LOG"] = str(canary_log)
    env["PYTHONIOENCODING"] = "utf-8"
    # The harness checks for a credential before it will call --agent-cmd. The
    # canary sends no packets; a placeholder makes a real call fail loudly with a
    # 401 rather than quietly spending the user's key.
    env.setdefault("KIRAAI_API_KEY", "canary-sends-no-packets")
    agent = canary_log.parent / "canary_agent.py"
    agent.write_text(CANARY, encoding="utf-8")
    cmd = [
        sys.executable, str(BENCH / "run_bench.py"),
        "--tasks-dir", str(TASKS_DIR),
        "--out", str(out),
    ]
    if arm is not None:
        cmd += ["--agent-cmd", f"{sys.executable} {agent}", "--arm", arm]
    else:
        cmd += ["--no-arm"]
    cmd += extra or []
    proc = subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8",
                          env=env, timeout=900)
    return proc.returncode, proc.stdout + proc.stderr, out


class Checks:
    """Accumulates results so one failure does not hide the rest."""

    def __init__(self) -> None:
        self.failures: list[str] = []

    def check(self, ok: bool, label: str, detail: str = "") -> None:
        mark = "ok  " if ok else "FAIL"
        print(f"[{mark}] {label}")
        if not ok:
            if detail:
                print(f"       {detail}")
            self.failures.append(label)


def main() -> int:
    c = Checks()
    tmp = Path(tempfile.mkdtemp(prefix="p7-manifest-"))
    log = tmp / "canary.log"

    print("P7.1 -- pinned run manifest contract. Stdlib only; canary agent; no provider.\n")

    # --- A real run, so every assertion below reads an EMITTED manifest -------
    rc, out, emitted = run_harness(tmp / "run_arm.json", log, arm="r1", extra=["--mode", "A"])
    if rc != 0 or not emitted.is_file():
        print(f"[FAIL] the harness did not produce a scored run (rc={rc})\n{out[-2000:]}")
        return 1
    doc = json.loads(emitted.read_text(encoding="utf-8"))
    real = doc.get("parity_manifest")

    # 1. Every pinned field present. A silently dropped field shrinks the
    #    requirement without anyone noticing.
    c.check(
        isinstance(real, dict) and set(real) == set(manifest.PINNED_FIELDS),
        f"every one of the {len(manifest.PINNED_FIELDS)} pinned fields is present in a real run",
        f"missing={sorted(set(manifest.PINNED_FIELDS) - set(real or {}))} "
        f"extra={sorted(set(real or {}) - set(manifest.PINNED_FIELDS))}",
    )

    # 2. An UNKNOWN is explicit and carries an impact. Fails three ways: dropped,
    #    null/0, or impact empty.
    unknown_entries = [
        (k, v) for k, v in (real or {}).items()
        if isinstance(v, dict) and v.get("state") == manifest.UNKNOWN
    ]
    c.check(bool(unknown_entries), "a real run records at least one UNKNOWN")
    c.check(
        all(isinstance(v.get("impact"), str) and v["impact"].strip() for _, v in unknown_entries),
        "every UNKNOWN carries a non-empty impact",
        f"empty-impact={[k for k, v in unknown_entries if not (v.get('impact') or '').strip()]}",
    )
    c.check(
        all(v.get("value") is None and not isinstance(v.get("value"), (int, float))
            for _, v in unknown_entries),
        "no UNKNOWN carries 0 or a bare numeric value",
    )

    # 3. Nothing anywhere in the manifest is a bare None. Null and 0 are the two
    #    serializations this contract exists to forbid.
    def bare_scalars(obj, path="") -> list[str]:
        bad = []
        if isinstance(obj, dict):
            for k, v in obj.items():
                if k == "value":
                    continue  # UNKNOWN.value is None BY CONTRACT; the state marks it
                bad += bare_scalars(v, f"{path}.{k}")
        elif isinstance(obj, list):
            for i, v in enumerate(obj):
                bad += bare_scalars(v, f"{path}[{i}]")
        elif obj is None:
            bad.append(path)
        return bad

    c.check(not bare_scalars(real), "no bare null anywhere in the manifest",
            f"at {bare_scalars(real)}")

    # 4. build_manifest refuses a caller-supplied digest. A passed-in digest is a
    #    digest of nothing.
    try:
        manifest.build_manifest(config_digest=manifest.known("sha256:deadbeef"))
        refused = False
    except ValueError:
        refused = True
    c.check(refused, "build_manifest refuses a caller-supplied config_digest")

    # 5. config_digest is a FUNCTION of the recorded conditions, not a constant.
    # Every knob DECLARED, so the digest tests exercise the digest rather than
    # the withhold path. `partial` below is the one that deliberately leaves a
    # knob UNKNOWN.
    base = dict(dataset_sha="d1", task_ids=["t1"], model="m1", timeout=120,
                random_seed=1, oracle_version="o1", target_repo_sha="r1",
                agent_sha_version="a1", provider="p1", context_limit=2048,
                effort_reasoning="none", cost_token_ceiling="0.05 USD/task",
                retry_allowance=3, network_policy="n", filesystem_policy="f",
                tool_permissions=["grep"], cpu_ram="x", harness_version="1.0.0",
                run_count=1, timestamp="t0", arm_cohort="r1", execution_traces=[])
    d1 = manifest.build_manifest(**{**base, "timeout": 120})["config_digest"]
    d2 = manifest.build_manifest(**{**base, "timeout": 600})["config_digest"]
    c.check(
        d1.get("value") != d2.get("value"),
        "config_digest differs when a knob differs",
        f"both were {d1}",
    )

    # 6. A digest over the known subset only would collide exactly when two runs
    #    differed in something nobody recorded -- the harness.sha256 blind spot.
    partial = manifest.build_manifest(**{**base, "timeout": None})
    c.check(
        manifest.is_unknown(partial["config_digest"]),
        "config_digest is UNKNOWN when any knob is UNKNOWN",
    )
    # ...for EVERY knob, not just the ones a mutation happened to name first.
    # An earlier version of this guard tested exactly one gap (timeout) and a
    # mutant that special-cased every OTHER field to skip the withhold check
    # sailed through green. Each pinned field is checked on its own so no single
    # field can be exempted.
    exempt = [
        f for f in manifest.PINNED_FIELDS
        if f != "config_digest"
        and not manifest.is_unknown(
            manifest.build_manifest(**{**base, f: None})["config_digest"]
        )
    ]
    c.check(
        not exempt,
        "config_digest is withheld for EVERY unknown knob, not a chosen few",
        f"exempt from withholding: {exempt}",
    )
    c.check(
        not manifest.is_unknown(manifest.build_manifest(**base)["config_digest"]),
        "config_digest is DECLARED when every knob is known (the healthy direction)",
    )

    # 7. BLOCKING difference -> NOT_COMPARABLE, naming the field.
    pair = manifest.compare_manifests(
        manifest.build_manifest(**{**base, "dataset_sha": "d1"}),
        manifest.build_manifest(**{**base, "dataset_sha": "d2"}),
    )
    c.check(
        pair["verdict"] == manifest.NOT_COMPARABLE
        and any(b["field"] == "dataset_sha" for b in pair["blocking"]),
        "a differing BLOCKING field yields NOT_COMPARABLE naming the field",
        json.dumps(pair["blocking"], ensure_ascii=False)[:300],
    )

    # 8. LIMITING difference -> LIMITED. Not COMPARABLE (over-refusal) and not
    #    NOT_COMPARABLE (silently ignoring a field that moves the score).
    pair = manifest.compare_manifests(
        manifest.build_manifest(**{**base, "context_limit": 2048}),
        manifest.build_manifest(**{**base, "context_limit": 4096}),
    )
    c.check(
        pair["verdict"] == manifest.LIMITED
        and any(x["field"] == "context_limit" for x in pair["limitations"]),
        "a differing LIMITING field yields LIMITED naming the field",
        json.dumps(pair, ensure_ascii=False)[:300],
    )

    # 9. UNKNOWN on ONE side is NOT agreement. This is the case a legacy
    #    artifact actually hits, and treating absent-vs-present as equal would let
    #    an unprovable pair be differenced.
    #
    #    Uses a BLOCKING field on purpose. `model` is LIMITING, so an UNKNOWN
    #    model on one side correctly yields LIMITED, not NOT_COMPARABLE -- an
    #    earlier version of this check asserted NOT_COMPARABLE against `model`
    #    and was testing the wrong classification rather than the code.
    pair = manifest.compare_manifests(
        manifest.build_manifest(**{**base, "oracle_version": None}),
        manifest.build_manifest(**{**base, "oracle_version": "o1"}),
    )
    c.check(
        pair["verdict"] == manifest.NOT_COMPARABLE and "oracle_version" in pair["unknown_one_side"],
        "an UNKNOWN BLOCKING field on ONE side is NOT_COMPARABLE",
        json.dumps(pair, ensure_ascii=False)[:300],
    )
    # ...and the LIMITING counterpart is LIMITED, not silently ignored.
    pair = manifest.compare_manifests(
        manifest.build_manifest(**{**base, "model": None}),
        manifest.build_manifest(**{**base, "model": "m1"}),
    )
    c.check(
        pair["verdict"] == manifest.LIMITED and "model" in pair["unknown_one_side"],
        "an UNKNOWN LIMITING field on ONE side is LIMITED, not ignored",
        json.dumps(pair, ensure_ascii=False)[:300],
    )

    # 10. UNKNOWN on BOTH sides is an INSTRUMENT gap, reported separately. If the
    #     comparator conflated this with case 9, a correct refusal and a bug
    #     would produce identical output -- the empty-0/read-as-real-0 shape.
    pair = manifest.compare_manifests(
        manifest.build_manifest(**{**base, "target_repo_sha": None}),
        manifest.build_manifest(**{**base, "target_repo_sha": None}),
    )
    c.check(
        "target_repo_sha" in pair["unknown_both_sides"]
        and pair["unknown_both_sides"] != pair["unknown_one_side"],
        "UNKNOWN on BOTH sides is distinguished from UNKNOWN on ONE side",
        json.dumps(pair, ensure_ascii=False)[:300],
    )

    # 11. DESCRIPTIVE never blocks. Timestamp differs on every pair by
    #     construction; blocking on it would make every pair non-comparable and
    #     get this function switched off.
    pair = manifest.compare_manifests(
        manifest.build_manifest(**{**base, "timestamp": "t0"}),
        manifest.build_manifest(**{**base, "timestamp": "t9999"}),
    )
    c.check(
        pair["verdict"] == manifest.COMPARABLE,
        "DESCRIPTIVE fields (timestamp) never block",
        json.dumps(pair, ensure_ascii=False)[:300],
    )

    # 12. Two fully-declared, identical manifests are COMPARABLE (healthy dir).
    pair = manifest.compare_manifests(
        manifest.build_manifest(**base), manifest.build_manifest(**base)
    )
    c.check(
        pair["verdict"] == manifest.COMPARABLE and pair["comparable"] is True,
        "two identical fully-declared manifests are COMPARABLE (the healthy direction)",
        json.dumps(pair, ensure_ascii=False)[:300],
    )

    # 13. A legacy artifact's null model/provider upgrade to UNKNOWN, not null.
    legacy = json.loads(
        (REPO / "evidence" / "bench_phase1" / "ps_run17_arm.json").read_text(encoding="utf-8")
    )
    upgraded = manifest.upgrade_legacy_manifest(legacy)
    c.check(
        manifest.is_unknown(upgraded["model"]) and manifest.is_unknown(upgraded["provider"])
        and (upgraded["model"].get("impact") or "").strip() != "",
        "the pinned artifact's null model/provider upgrade to UNKNOWN with an impact, not null",
    )
    c.check(
        set(upgraded) == set(manifest.PINNED_FIELDS),
        "the upgraded legacy manifest carries all pinned fields",
    )

    # 14. --parity-against against that legacy artifact refuses, and says why.
    rc, out, emitted2 = run_harness(
        tmp / "run_parity.json", tmp / "canary2.log", arm="r1",
        extra=["--mode", "A", "--parity-against",
               str(REPO / "evidence" / "bench_phase1" / "ps_run17_arm.json")],
    )
    parity_doc = json.loads(emitted2.read_text(encoding="utf-8")) if emitted2.is_file() else {}
    parity = parity_doc.get("parity") or {}
    c.check(
        rc == 0 and parity.get("verdict") in (manifest.NOT_COMPARABLE, manifest.LIMITED),
        "--parity-against a legacy artifact is refused, not crashed and not COMPARABLE",
        json.dumps(parity, ensure_ascii=False)[:300],
    )

    # 15. --compare is NOT widened. RUNNER.md:658-660 forbids it, and the two
    #     answer different questions.
    c.check(
        "parity" not in (parity_doc.get("comparison") or {})
        and isinstance(parity_doc.get("comparison"), type(None)),
        "--compare wrote no manifest key (only --parity-against writes report['parity'])",
    )

    # 16. THE WIRING CHECK. manifest.py could be perfect, fully unit-tested, and
    #     never called. This runs the harness and reads the emitted json, which is
    #     the only assertion that can tell the difference.
    rc2, out2, emitted3 = run_harness(tmp / "run_oracle.json", tmp / "canary3.log", arm=None)
    oracle_doc = json.loads(emitted3.read_text(encoding="utf-8")) if emitted3.is_file() else {}
    om = oracle_doc.get("parity_manifest")
    c.check(
        rc2 == 0 and isinstance(om, dict) and len(om) == len(manifest.PINNED_FIELDS),
        "WIRING: an oracle-only run still emits a complete manifest (end to end)",
    )

    # 17. The agent payload is byte-identical to the 5 keys it has always had.
    #     Adding a manifest/mode/budget key would leak run settings (and invite
    #     an oracle key) into the candidate, and would not crash anything -- it
    #     would silently invalidate every score ever measured.
    if log.is_file():
        seen = {tuple(json.loads(line)) for line in log.read_text(encoding="utf-8").splitlines() if line.strip()}
        expected = {("domain", "model", "prompt", "provider", "task_id")}
        c.check(seen == expected, "the agent payload is exactly 5 keys (no settings leak)",
                f"saw {sorted(seen)}")
    else:
        c.check(False, "the agent payload is exactly 5 keys (no settings leak)", "canary never ran")

    # 18. A scored run with no --mode is refused; with --mode it is accepted.
    rc_nomode, _, emitted_nm = run_harness(tmp / "run_nomode.json", tmp / "canary4.log", arm="r1")
    nomode_doc = json.loads(emitted_nm.read_text(encoding="utf-8")) if emitted_nm.is_file() else {}
    c.check(
        rc_nomode == 5 and any("--mode" in p for p in nomode_doc.get("selfcheck_problems") or []),
        "a scored run that declared no --mode is refused with EXIT 5",
        f"rc={rc_nomode} problems={nomode_doc.get('selfcheck_problems')}",
    )
    c.check(rc == 0, "a scored run that declared --mode A is accepted (the healthy direction)",
            f"rc={rc}")

    # 19. Mode C without its pinned budget is refused.
    rc_c, _, emitted_c = run_harness(tmp / "run_modec.json", tmp / "canary5.log", arm="r1",
                                     extra=["--mode", "C"])
    modec_doc = json.loads(emitted_c.read_text(encoding="utf-8")) if emitted_c.is_file() else {}
    c.check(
        rc_c == 5 and any("--budget-per-task-usd" in p for p in modec_doc.get("selfcheck_problems") or []),
        "mode C without a pinned budget is refused",
        f"rc={rc_c} problems={modec_doc.get('selfcheck_problems')}",
    )
    rc_c2, _, _ = run_harness(tmp / "run_modec2.json", tmp / "canary6.log", arm="r1",
                              extra=["--mode", "C", "--budget-per-task-usd", "0.05"])
    c.check(rc_c2 == 0, "mode C with a pinned budget is accepted (the healthy direction)",
            f"rc={rc_c2}")

    print()
    if c.failures:
        print(f"FAILED: {len(c.failures)} check(s)")
        for f in c.failures:
            print(f"  - {f}")
        return 1
    print(f"ok: {len(manifest.PINNED_FIELDS)} pinned fields, UNKNOWN contract, and comparability all hold")
    return 0


if __name__ == "__main__":
    sys.exit(main())