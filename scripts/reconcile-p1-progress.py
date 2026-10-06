"""Reconcile P1 tracking from the authorized live campaign, never from worker claims."""
import argparse
from collections import Counter
import datetime as dt
import json
from pathlib import Path
import statistics
import sys

ROOT = Path(__file__).resolve().parent.parent
AREA = ROOT / "evidence/v2_execution/p1"
MODEL = "openrouter/inclusionai/ling-3.1-flash"


def read(path):
    return json.loads(path.read_text(encoding="utf-8"))


def relative(path):
    return path.relative_to(ROOT).as_posix()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", help="Explicit live check; default is the most recently started Ling campaign")
    parser.add_argument("--model", default=MODEL, help="Exact model identity to reconcile; histories stay separate")
    args = parser.parse_args()
    checks = ROOT / "evidence/v2_execution/checks"
    CHECK = checks / (args.check + ".json") if args.check else max(
        checks.glob("p1-*-live-*.json"), key=lambda path: read(path)["started_at"])
    check = read(CHECK)
    started = dt.datetime.fromisoformat(check["started_at"])
    campaigns = []
    for path in (ROOT / "evaluation/reports/p15").glob("*/preflight.json"):
        try:
            timestamp = dt.datetime.strptime(path.parent.name, "%Y%m%dT%H%M%S%fZ").replace(tzinfo=dt.timezone.utc)
        except ValueError:
            continue
        payload = read(path)
        if timestamp >= started and payload.get("model") == args.model:
            campaigns.append(path)
    campaign = max(campaigns, key=lambda p: p.parent.name) if campaigns else None
    summary_path = next(campaign.parent.glob("*-summary.json"), None) if campaign else None
    summary = read(summary_path) if summary_path else {}
    campaign_data = read(campaign) if campaign else {}
    instrument = campaign_data.get("instrument", "runtime")
    family = campaign_data.get("task_family", "source-qa")
    oracle_path = campaign.parent / "oracle-preflight.json" if campaign else None
    oracle = read(oracle_path) if oracle_path and oracle_path.exists() else {}
    observed_runs = []
    if campaign:
        directory = ROOT / "evaluation/baselines/p15" / campaign.parent.name
        for raw in sorted(directory.glob("*-r[0-9]*.json")):
            if raw.name.endswith(".process.json"):
                continue
            payload = read(raw)
            suite = payload.get("agent") or {}
            tasks = suite.get("per_task") or []
            attempts = [a for t in tasks for a in (t.get("diagnostics") or {}).get("model_attempts") or []]
            observed_runs.append({"raw_evidence": relative(raw), "outcomes": dict(Counter(t.get("outcome") for t in tasks)),
                                  "coverage": suite.get("coverage"), "score": suite.get("score"),
                                  "usable_verdicts": suite.get("provider_calls_made"),
                                  "physical_attempt_records": len(attempts),
                                  "physical_error_kinds": dict(Counter(a.get("error_kind") for a in attempts
                                                                      if a.get("outcome") == "failure"))})
    accepted = (check.get("status") == "FINISHED" and check.get("exit_code") == 0
                and summary.get("baseline_accepted") is True
                and summary.get("meets_repeat_protocol") is True
                and summary.get("identity_consistent") is True
                and summary.get("run_count", 0) >= 3 and not summary.get("refused_runs"))
    status = "IN_PROGRESS" if check["status"] == "RUNNING" else "BLOCKED"
    if accepted:
        sys.path.insert(0, str(ROOT / "evaluation/bench"))
        import run_p15_baseline as baseline
        directory = ROOT / "evaluation/baselines/p15" / campaign.parent.name
        recovered = [baseline.load_run_artifact(p) for p in sorted(directory.glob("*-r[0-9]*.json"))
                     if not p.name.endswith(".process.json")]
        recomputed = baseline.summarise(recovered, instrument)
        if not recomputed["meets_repeat_protocol"] or recomputed["runs"] != summary["runs"]:
            raise SystemExit("Refusing baseline tracking: stored process artifacts do not reproduce summary")
        status = "CODING_BASELINE_ACCEPTED_PRELIMINARY" if family == "coding-repair" else "SOURCE_QA_BASELINE_ACCEPTED_PRELIMINARY"
    rates = [r["rate"] for r in summary.get("runs", [])] if accepted else []
    report = {"status": status, "phase_complete": False,
              "phase_scope": ("Python pure-function file repair; production repo/editor parity unmeasured"
                              if family == "coding-repair" else "Source identifier QA only; coding repair unmeasured"),
              "model": args.model, "provider": campaign_data.get("provider"),
              "instrument": instrument, "task_family": family,
              "workers": campaign_data.get("workers"), "required_repeats": 3,
              "live_check": relative(CHECK), "campaign_preflight": relative(campaign) if campaign else None,
              "campaign_summary": relative(summary_path) if summary_path else None,
              "oracle": {"evidence": relative(oracle_path) if oracle_path and oracle_path.exists() else None,
                         "behavioral": oracle.get("oracle", {}).get("behavioral"),
                         "population": oracle.get("population", {}).get("tasks_loaded")},
              "baseline_accepted": accepted, "score_median": statistics.median(rates) if rates else None,
              "runs": summary.get("runs", []), "refused_runs": summary.get("refused_runs", []),
              "observed_runs_not_promoted": observed_runs,
              "hosted_ci": "WAIVED_BY_USER", "cost_verification": "UNKNOWN",
              "endpoint_probe": "evidence/v2_execution/provider-p1-kira-resume.json" if campaign_data.get("provider") == "kira" else "evidence/v2_execution/provider-p1-ling-20261006.json",
              "external_blocker_evidence": relative(CHECK),
              "external_blocker": "Terminal provider RATE_LIMIT recorded; no full-coverage baseline"
              if status == "BLOCKED" and any(r["physical_error_kinds"].get("RATE_LIMIT") for r in observed_runs) else None,
              "local_checks": ["p1-requirement-admission", "p1-admission-integrated", "p1-split-contract",
                               "p1-runtime-contract-final", "p1-baseline-admission-final", "p1-parallel-baseline-final",
                               "p1-wind-cli-build", "p1-ling-preflight"],
              "remaining": ["Representative coding task mix and executable grading beyond source-QA",
                            "Do not promote routing/AUTO or claim coding parity from this narrow baseline"]}
    AREA.mkdir(parents=True, exist_ok=True)
    (AREA / "progress.json").write_text(json.dumps(report, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    path = ROOT / "docs/roadmap/BASELINE.json"
    canonical = read(path)
    canonical["current_p1"] = report
    path.write_text(json.dumps(canonical, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    state_path = ROOT / "docs/roadmap/CURRENT_STATE.md"
    state_text = state_path.read_text(encoding="utf-8")
    start, end = "<!-- P1-CURRENT:START -->", "<!-- P1-CURRENT:END -->"
    behavioral = report["oracle"].get("behavioral") or {}
    content = f"""{start}
## P1 — campaign hiện tại, 2026-10-06

Trạng thái **{status}**, model `{args.model}` qua `{report['provider']}`.
Baseline accepted: **{accepted}**, median score: `{report['score_median']}`.
Phạm vi: {report['phase_scope']}. Phase 1 tổng thể chưa đóng.
Behavioral preflight: {behavioral.get('tasks_passed')}/{behavioral.get('tasks_total')} VALID;
đây là instrument evidence, không thay score của agent.
Campaign dùng {report['workers']} worker và yêu cầu ba repeat cùng identity;
raw/process receipt và refusal tại `{report['campaign_summary'] or report['live_check']}`.
Các campaign trước được giữ riêng, không gộp kết quả khác model hoặc identity.
Provider diagnostic: `{report['external_blocker_evidence']}`.
Hosted CI **WAIVED_BY_USER**; P0 giữ CLOSED_WITH_USER_CI_WAIVER và 11 failure đã đo.
Tracking đầy đủ: `BASELINE.json.current_p1`, `evidence/v2_execution/p1/progress.json`.
{end}
"""
    if start in state_text:
        before, tail = state_text.split(start, 1)
        _, after = tail.split(end, 1)
        state_text = before + content + after.lstrip("\n")
    else:
        heading, rest = state_text.split("\n", 1)
        state_text = heading + "\n\n" + content + "\n" + rest.lstrip("\n")
    state_path.write_text(state_text, encoding="utf-8")
    roadmap = ROOT / "docs/roadmap/WIND_AGENT_V2.md"
    text = roadmap.read_text(encoding="utf-8")
    lines = text.splitlines()
    for i, line in enumerate(lines):
        if line.startswith("| P1.5 Chốt baseline agent X"):
            metric = f"median={report['score_median']}; {summary.get('run_count', 0)} repeat" if accepted else "score=null; baseline chưa được nghiệm thu"
            lines[i] = f"| P1.5 Chốt baseline agent X | {status} — {family} | evaluation | `evidence/v2_execution/p1/progress.json`; `{report['campaign_summary'] or report['live_check']}` | `{args.model}` qua `{report['provider']}`; WindAgent runtime, {report['workers']} worker, 3 repeats; receipt exit/hash raw artifact; lịch sử giữ riêng | {metric} | Coverage/physical request/oracle/identity fail-closed; scope {family} |"
        elif line.startswith("| P1.6 CI benchmark tiers"):
            lines[i] = line.replace("PARTIAL — local offline verified, hosted NOT_VERIFIED", "LOCAL IMPLEMENTED; HOSTED WAIVED_BY_USER").replace("Chưa chạy hosted CI/live release", "Người dùng miễn hosted CI; không claim hosted/live release pass")
        elif line.startswith("| P1.1 Loader và harness composition"):
            lines[i] = line.replace("PARTIAL — IMPLEMENTED loader", "LOCAL CONTRACTS VERIFIED; coding scope PARTIAL").replace("`evaluation/bench/run_bench.py:250-284`", "`checks/p1-admission-integrated.log`; `checks/p1-requirement-admission.log`")
        elif line.startswith("| P1.2 Dataset"):
            lines[i] = line.replace("grading không |do model tự chấm", "grading không do model tự chấm")
        elif line.startswith("| P1.4 Coding-agent"):
            columns = line.split("|")
            columns[2] = f" INSTRUMENT LOCAL VERIFIED; Ling campaign {status} "
            lines[i] = "|".join(columns).replace("không | chỉ runner", "không chỉ runner")
    roadmap.write_text("\n".join(lines) + "\n", encoding="utf-8")
    print(json.dumps({"status": status, "accepted": accepted, "median": report["score_median"],
                      "campaign": report["campaign_preflight"]}, ensure_ascii=False))


if __name__ == "__main__":
    main()
