#!/usr/bin/env python3
"""Reconcile the three canonical P0 outputs from retained, completed evidence."""
from __future__ import annotations

import hashlib
import json
from pathlib import Path


ROOT = Path(__file__).resolve().parent.parent
AREA = ROOT / "evidence/v2_execution/p0"
CHECKS = ROOT / "evidence/v2_execution/checks"


def read(path):
    return json.loads(path.read_text(encoding="utf-8"))


def section(path, content):
    text = path.read_text(encoding="utf-8")
    start, end = "<!-- P0-CURRENT:START -->", "<!-- P0-CURRENT:END -->"
    block = f"{start}\n{content.rstrip()}\n{end}\n"
    if start in text:
        before, tail = text.split(start, 1)
        _, after = tail.split(end, 1)
        text = before + block + after.lstrip("\n")
    else:
        heading, rest = text.split("\n", 1)
        text = heading + "\n\n" + block + "\n" + rest.lstrip("\n")
    path.write_text(text, encoding="utf-8")


def main():
    decision_path = AREA / "user-decision.json"
    decision = read(decision_path) if decision_path.exists() else {}
    waived = decision.get("hosted_ci") == "WAIVED_BY_USER"
    state = "CLOSED_WITH_USER_CI_WAIVER" if waived else "LOCAL_COMPLETE_HOSTED_CI_NOT_VERIFIED"
    hosted = "WAIVED_BY_USER" if waived else "NOT_VERIFIED"
    initial = read(AREA / "initial-ground-truth.json")
    final = read(AREA / "tested-ground-truth.json")
    summary = read(AREA / "workspace-summary.json")
    if not summary["complete"]:
        raise SystemExit("Refusing canonical totals: workspace evidence is incomplete")
    unchanged = initial["source_files"] == final["source_files"] and initial["persistence"] == final["persistence"]
    if not unchanged or initial["head_sha"] != final["head_sha"]:
        raise SystemExit("Refusing acceptance: measured Rust/migration snapshot changed during the run")
    for filename, digest in summary["inputs"].items():
        if hashlib.sha256((ROOT / filename).read_bytes()).hexdigest() != digest:
            raise SystemExit(f"Refusing altered input: {filename}")
    checks = [read(p) for p in sorted(CHECKS.glob("p0-*.json"))]
    if any(c["status"] == "RUNNING" for c in checks):
        raise SystemExit("Refusing reconciliation while a P0 check is running")
    failures = [{"package": target.get("package"), "target": target["label"], **failure}
                for target in summary["targets"] for failure in target["failures"]]
    primary = {name: sum(f["primary"] == name for f in failures)
               for name in ("ENVIRONMENT", "CODE", "WIP", "UNKNOWN")}
    if sum(primary.values()) != summary["totals"]["failed"]:
        raise SystemExit("Refusing unpartitioned failure counts")
    auxiliary_failures = [
        {"check": c["name"], "primary": "UNKNOWN", "exit_code": c.get("exit_code"),
         "log": c["log"], "reason": "Separate gate/launch failure; see raw diagnostic, not an additional Rust test failure."}
        for c in checks if c.get("exit_code", 0) != 0 and c["name"] != "p0-workspace-all-features-host"]
    auxiliary_review = read(AREA / "auxiliary-review.json")
    for row in auxiliary_review["classifications"]:
        matches = [failure for failure in auxiliary_failures if failure["check"] == row["check"]]
        if len(matches) != 1 or row["primary"] not in ("ENVIRONMENT", "CODE", "WIP", "UNKNOWN"):
            raise SystemExit(f"Invalid auxiliary failure review: {row['check']}")
        matches[0].update(row)
    absence = read(AREA / "absence-review.json")
    sandbox = read(AREA / "sandbox-capability.json")
    baseline_path = ROOT / "docs/roadmap/BASELINE.json"
    baseline = read(baseline_path)
    previous = baseline.get("current_inventory")
    current = {"head_sha": initial["head_sha"], "worktree_dirty": True,
               "size": initial["size"], "method": initial["measurement_method"],
               "evidence": "evidence/v2_execution/p0/initial-ground-truth.json",
               "captured_at": initial["captured_at"],
               "note": "Dirty source-area LF snapshot; explicit scope, preserved USER WIP. Historical size/test_runs are separate."}
    if previous and previous != current:
        history = baseline.setdefault("historical_inventory", [])
        if previous not in history:
            history.append(previous)
    baseline["current_inventory"] = current
    if "historical_verified_absences" not in baseline:
        baseline["historical_verified_absences"] = baseline.get("verified_absences", [])
    baseline["verified_absences"] = []
    baseline["semantic_review"] = {
        "evidence": "evidence/v2_execution/p0/absence-review.json",
        "records": [{"id": r["id"], "status": r["status"], "finding": r["finding"]}
                    for r in absence["records"]],
        "absence_outside_audited_paths": "UNKNOWN",
        "note": "Historical zero-hit entries do not establish semantic absence. PRESENT/PARTIAL describe the investigated capability, not acceptance."}
    baseline["historical_top_level_note"] = "snapshot, size, measurement_method and earlier test_runs retain their original historical scope; current_inventory and current_p0 are authoritative for the current measurement."
    baseline["persistence"].update({k: initial["persistence"][k] for k in ("migrations", "domain_tables", "indexes")})
    baseline["persistence"].update(measured_at=initial["captured_at"], head_sha=initial["head_sha"], worktree_dirty=True,
                                   evidence=[current["evidence"], "evidence/v2_execution/checks/p0-schema-counts.log"])
    record = {"label": "p0_workspace_20261006", **summary["run"], **summary["totals"],
              "complete": True, "scope": "37 workspace members, all features including system-gates; serial, no-fail-fast; Windows host",
              "target_count": summary["target_count"], "expected_binary_count": summary["expected_binary_count"],
              "failure_partition": primary, "adapters_subset": summary["wind_adapters"],
              "summary": "evidence/v2_execution/p0/workspace-summary.json",
              "not_additive_with": "all historical and targeted test runs"}
    baseline["test_runs"] = [r for r in baseline["test_runs"] if r.get("label") != record["label"]] + [record]
    if "historical_ground_truth_status" not in baseline:
        baseline["historical_ground_truth_status"] = baseline.get("ground_truth_status")
    baseline["ground_truth_status"] = {
        "state": state, "established": summary["totals"],
        "scope": record["scope"], "failure_partition": primary,
        "source": record["summary"], "blocks": [] if waived else ["Hosted sandbox CI artifact has not been measured"],
        "still_not_a_product_claim": "Complete test measurement does not certify green correctness, agent capability, parity or production readiness."}
    baseline["current_p0"] = {"measurement_status": state,
                              "user_decision": "evidence/v2_execution/p0/user-decision.json" if waived else None,
                              "workspace_correctness": "PASS" if not failures else "FAIL",
                              "source_snapshot_unchanged_during_run": unchanged,
                              "snapshot_scope": "Rust files in ten source/test areas and SQLite migrations. Docs, CI and Python evidence tooling were edited during measurement; no claim that every worktree byte was immutable.",
                              "sandbox_local_status": sandbox["status"], "sandbox_hosted_ci": hosted,
                              "hosted_ci_proposal": "evidence/v2_execution/p0/ci-publication-manifest.json",
                              "snapshot": current["evidence"], "checks": checks,
                              "failure_partition": primary,
                              "auxiliary_failures": auxiliary_failures,
                              "reproduce": ["python scripts/capture-v2-ground-truth.py",
                                            "Copy-Item evidence/v2_execution/ground-truth.json evidence/v2_execution/p0/initial-ground-truth.json",
                                            "python scripts/run-v2-check.py --name p0-workspace-all-features-host --timeout 4200 -- python scripts/cargo-lock.py cargo test --workspace --locked --all-features --no-fail-fast -- --test-threads=1",
                                            "python scripts/capture-v2-ground-truth.py",
                                            "Copy-Item evidence/v2_execution/ground-truth.json evidence/v2_execution/p0/tested-ground-truth.json",
                                            "python scripts/run-v2-check.py --name p0-expected-targets --timeout 900 -- python scripts/cargo-lock.py cargo test --workspace --locked --all-features --no-run --message-format=json",
                                            "python scripts/run-v2-check.py --name p0-metadata --timeout 120 -- python scripts/cargo-lock.py cargo metadata --locked --all-features --no-deps --format-version 1",
                                            "python scripts/summarize-p0-tests.py --log evidence/v2_execution/checks/p0-workspace-all-features-host.log --artifacts evidence/v2_execution/checks/p0-expected-targets.log --metadata evidence/v2_execution/checks/p0-metadata.log --run evidence/v2_execution/checks/p0-workspace-all-features-host.json --classifications evidence/v2_execution/p0/failure-review.json --out evidence/v2_execution/p0/workspace-summary.json",
                                            "python scripts/reconcile-p0-ground-truth.py"],
                              "note": "Re-run on the same hashed source/migration snapshot. Primary UNKNOWN is explicit, not a green result. " + ("User waived hosted CI; no hosted pass is claimed." if waived else "Hosted CI requires a real runner artifact.")}
    baseline_path.write_text(json.dumps(baseline, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    counts = summary["totals"]
    adapters = summary["wind_adapters"]
    checks_table = "\n".join(f"| `{c['name']}` | {c['status']} | {c.get('exit_code', 'UNKNOWN')} | `{c['log']}` |" for c in checks)
    section(ROOT / "docs/roadmap/CURRENT_STATE.md", f"""## P0 — ground truth hiện tại, 2026-10-06

**Phép đo local đã hoàn tất; P0 {state}; hosted CI {hosted}.** SHA
`{initial['head_sha']}`, worktree dirty được giữ nguyên WIP. Hash Rust/migration
trước và sau lượt test khớp; snapshot ở `{current['evidence']}`.
Các mục lịch sử bên dưới không mô tả checkout hiện tại.
Phạm vi hash là Rust và SQL; tài liệu, CI và Python tooling được cập nhật trong
lượt này. Không claim toàn bộ byte của worktree đã đóng băng hoặc đã commit.

- Quy mô: {initial['size']['rust_physical_lines_total']:,} LF physical lines,
  {initial['size']['rust_files']} file Rust trong mười vùng source/test;
  {initial['size']['workspace_members']} members, {initial['size']['capability_manifests']} capability.
- SQLite: {initial['persistence']['migrations']} migration / {initial['persistence']['domain_tables']} domain tables / {initial['persistence']['indexes']} indexes,
  apply vào SQLite thật rồi đọc sqlite_master; không tính ledger schema_versions.
- Workspace: **{counts['passed']} pass / {counts['failed']} fail / {counts['ignored']} ignored**,
  {summary['target_count']} header/result pairs; {summary['expected_binary_count']} binary
  được đối chiếu compiler-artifact, all-features bao gồm system-gates, no-fail-fast,
  test-threads=1. Exit {summary['run']['exit_code']}; đây là phép đo đầy đủ, không phải acceptance xanh.
- `wind-adapters` là subset của cùng run: **{adapters['totals']['passed']} pass /
  {adapters['totals']['failed']} fail / {adapters['totals']['ignored']} ignored**,
  {adapters['target_count']} targets; không cộng lại vào workspace.
- Primary partition: {primary}; mỗi failure có tên và dòng log trong
  `evidence/v2_execution/p0/workspace-summary.json`. UNKNOWN giữ nguyên uncertainty.
- P0.4: audit sáu subsystem có search scope, call path và giới hạn tại
  `evidence/v2_execution/p0/absence-review.json`; PARTIAL mô tả capability,
  không dùng zero symbol hits làm bằng chứng absence toàn repo.
- Sandbox host: **{sandbox['status']}**; CI classifier giữ fail-closed và upload
  log/JSON. Hosted CI **{hosted}**, chưa có artifact runner của patch này.
  Quyết định người dùng: `{baseline['current_p0']['user_decision']}`; không claim CI pass.

Tái sinh ba output: `python scripts/reconcile-p0-ground-truth.py` từ raw evidence;
chuỗi lệnh đo lại ở `BASELINE.json.current_p0.reproduce`. ADR-022 là governance;
log/JSON hỗ trợ không phải output canonical thứ tư. Không đổi kiến trúc hoặc P6.

| Check | Trạng thái | Exit | Log |
|---|---|---|---|
{checks_table}
""")
    rows = "\n".join(f"| `{f['package']}/{f['target']}` | `{f['test']}` | {f['primary']} | {f['reason'].replace('|', '/')} | log:{f['line']} |" for f in failures)
    auxiliary_rows = "\n".join(f"| `{f['check']}` | {f['primary']} | {f['exit_code']} | {f['reason']} | `{f['log']}` |" for f in auxiliary_failures)
    section(ROOT / "docs/roadmap/FAILURE_TAXONOMY.md", f"""## P0 — partition hiện tại, 2026-10-06

Run đầy đủ ở SHA `{initial['head_sha']}`, dirty scope có hash trước/sau khớp.
Nguồn: `evidence/v2_execution/checks/p0-workspace-all-features-host.log` và
`evidence/v2_execution/p0/workspace-summary.json`. Lịch sử bên dưới giữ nguyên;
không dùng attribution 56/57 cũ làm kết luận của run hiện tại.

Primary labels: **{primary}**, tổng **{sum(primary.values())} = {counts['failed']}**.
UNKNOWN là chưa chứng minh root cause; secondary tags có thể overlap, không cộng
vào partition. Failure thuộc vùng P6 vẫn giữ ownership USER và không bị sửa.
Retry chỉ chứng minh flake nếu có log đối chứng, không suy từ tên test.

| Package/target | Failure | Primary | Lý do/phạm vi | Dòng log |
|---|---|---|---|---|
{rows}

Các check khác có exit khác 0 được ghi riêng, không cộng vào số failure Rust:

| Check | Primary | Exit | Lý do | Log |
|---|---|---|---|---|
{auxiliary_rows}

Quyết định P0.8: giữ job sandbox riêng và hard deny; chỉ AVAILABLE khi sáu test
Windows confinement thật pass, exit 0 và transcript đầy đủ. Generic POLICY_DENIED,
compile error hoặc không chạy test không chứng minh capability. Artifact host
`evidence/v2_execution/p0/sandbox-capability.json`; hosted CI {hosted}.
""")
    roadmap = ROOT / "docs/roadmap/WIND_AGENT_V2.md"
    text = roadmap.read_text(encoding="utf-8")
    start = text.index("### Phase 0 —")
    end = text.index("### Phase 1 —", start)
    updated = f"""### Phase 0 — Thiết lập ground truth

**Mục tiêu:** có số đo đúng trước khi đổi kiến trúc V2. **Cấm:** thay đổi kiến trúc.
**Lượt 2026-10-06:** ground truth local đã đo trọn; P0 **{state}**.
Hosted CI **{hosted}** theo quyết định người dùng tại
`evidence/v2_execution/p0/user-decision.json`. P0 không đồng nghĩa với workspace xanh hoặc baseline năng lực agent.

| Mục | STATUS | OWNER | EVIDENCE | CHANGE | METRIC | GATE |
|---|---|---|---|---|---|---|
| P0.1 Chốt SHA + worktree | MEASURED | roadmap owner | `evidence/v2_execution/p0/initial-ground-truth.json`, `tested-ground-truth.json` | Giữ USER WIP; đối chiếu hash trước/sau test | `{initial['head_sha'][:12]}`, dirty; Rust/migration không đổi | Scope explicit; không claim clean commit |
| P0.2 Đếm quy mô + method | MEASURED | roadmap owner | `scripts/capture-v2-ground-truth.py`; `BASELINE.json.current_inventory` | Đếm LF trong mười vùng source/test, hash từng file | {initial['size']['rust_physical_lines_total']} LOC / {initial['size']['rust_files']} Rust files; {initial['size']['workspace_members']} members / {initial['size']['capability_manifests']} manifests | Không trộn LOC lịch sử gồm spikes |
| P0.3 Đếm bảng/index | MEASURED + LOCAL PASS | persistence owner | `checks/p0-schema-counts.log`; `BASELINE.json.persistence` | Apply SQL vào SQLite, query sqlite_master | {initial['persistence']['migrations']} migrations / {initial['persistence']['domain_tables']} domain tables / {initial['persistence']['indexes']} indexes | Ledger schema_versions tách riêng; drift fail-closed |
| P0.4 Xác nhận phần không có | MEASURED — scope + UNKNOWN explicit | roadmap owner | `evidence/v2_execution/p0/absence-review.json`; source/call paths đã đọc | Review sáu subsystem; sửa false absence telemetry/harness/context observer | PRESENT/PARTIAL và giới hạn từng record | Không suy absence toàn repo từ zero symbol/glob hits |
| P0.5 Test workspace | MEASURED FULL; correctness {'FAIL' if failures else 'PASS'} | runtime + evaluation | `checks/p0-workspace-all-features-host.log`; `p0/workspace-summary.json` | Chạy host Windows, all-features/no-fail-fast/serial; compiler-artifact + metadata đối chiếu target | {counts['passed']} pass / {counts['failed']} fail / {counts['ignored']} ignored; {summary['target_count']} targets | Header/result khớp; tất cả binary và doctest dự kiến được chạy |
| P0.6 Phân loại failure | MEASURED — UNKNOWN explicit | evaluation; USER cho P6 | `FAILURE_TAXONOMY.md`; `p0/workspace-summary.json` | Primary riêng khỏi secondary tags; không suy flake khi thiếu retry evidence | Environment {primary['ENVIRONMENT']} / Code {primary['CODE']} / WIP {primary['WIP']} / UNKNOWN {primary['UNKNOWN']} | Primary sum = {counts['failed']}; các gate/launch failure ghi riêng |
| P0.7 Chạy trọn wind-adapters | MEASURED FULL; correctness {'FAIL' if adapters['totals']['failed'] else 'PASS'} | adapters + evaluation | `p0/workspace-summary.json.wind_adapters`; cùng raw workspace log | Subset được map bằng executable/package, không cộng trùng | {adapters['totals']['passed']} pass / {adapters['totals']['failed']} fail / {adapters['totals']['ignored']} ignored; {adapters['target_count']} targets | Full crate correctness; không phải agent benchmark |
| P0.8 Sandbox cho CI | IMPLEMENTED + LOCAL {sandbox['status']}; HOSTED {hosted} | security + CI owner | `.github/workflows/ci.yml`; `scripts/check-sandbox-evidence.py`; `p0/sandbox-capability.json`; `p0/user-decision.json` | Giữ job riêng + hard deny; chỉ AVAILABLE khi sáu test confinement thật pass; upload log/JSON khi fail | 31 classifier checks; sáu probe thật trên host | {'Người dùng miễn hosted CI; không claim hosted pass' if waived else 'Còn cần artifact Windows hosted CI của patch này'}; không tắt deny để xanh |
| P0.9 Chốt phạm vi file sửa | MEASURED — dirty scope explicit | USER + roadmap owner | Snapshot hash trước/sau; catalog/architecture trong log hiện tại | Giữ WIP; không revert để tạo tree sạch giả | Hash Rust/migration khớp; catalog và architecture được chạy thật | Dirty được khai rõ; strict fmt/clippy có verdict/log riêng |
| P0.10 ADR roadmap | ACCEPTED + RECONCILED | roadmap owner | `docs/adr/ADR-022-roadmap-v2-back-into-tracking.md` | Sửa attribution lịch sử, ba measurement outputs, OWNER và dirty scope | Sáu trường; Markdown nguồn + HTML generated | ADR là governance prerequisite, không là output đo thứ tư |

**Canonical measurement outputs:** `CURRENT_STATE.md` · `BASELINE.json` ·
`FAILURE_TAXONOMY.md`. Log/snapshot/JSON hỗ trợ kiểm chứng; ADR-022 là governance.
`python scripts/reconcile-p0-ground-truth.py` tái sinh ba output từ evidence đã
chốt; chuỗi lệnh đo lại ở `BASELINE.json.current_p0.reproduce`.

**Exit:** phép đo local đủ SHA/scope, target coverage, adapters trọn và partition
có UNKNOWN rõ ràng. Quyết định sandbox đã ghi và classifier đã kiểm chứng local.
**Hosted CI: {hosted}.** {'P0 đóng theo phạm vi người dùng chấp nhận; không còn yêu cầu publish/chạy CI.' if waived else 'Cần artifact runner thật của workflow mới để đóng gate.'}
Không diễn giải test đỏ là partial run; cũng không diễn giải phép đo đầy đủ là
workspace acceptance xanh. Các số 2.452/57/17 và 317/1/1 trong record trước là
lịch sử; không cộng vào run này.

---

"""
    text = text[:start] + updated + text[end:]
    text = text.replace(
        '> (2026-10-04), chưa reconcile với `BASELINE.json:5-12` trong review này.\n> **Review roadmap:** 2026-10-04, worktree dirty; không chứng nhận lại P0.',
        f'> (2026-10-04) được giữ riêng với record hiện tại.\n> **P0 cập nhật:** 2026-10-06, dirty scope explicit; {state}; hosted CI {hosted}.')
    text = text.replace(
        '> **P0 cập nhật:** 2026-10-06, dirty scope explicit; đo local trọn, hosted CI NOT_VERIFIED.',
        f'> **P0 cập nhật:** 2026-10-06, dirty scope explicit; {state}; hosted CI {hosted}.')
    text = text.replace(
        '- Snapshot worktree/SHA giữa CURRENT_STATE/BASELINE và “P0 đóng” header cũ\n  chưa reconcile. Các record P0 là lịch sử; không claim toàn checkout xanh.',
        '- Snapshot P0 hiện tại đã reconcile với hash Rust/SQL và raw test log.\n  Hosted sandbox CI chưa có artifact; workspace correctness chưa xanh.')
    if waived:
        text = text.replace('Hosted sandbox CI chưa có artifact; workspace correctness chưa xanh.',
                            'Hosted sandbox CI được người dùng miễn chạy; workspace correctness chưa xanh.')
    roadmap.write_text(text, encoding="utf-8")
    print(json.dumps({"current_p0": baseline["current_p0"]["measurement_status"], "totals": counts, "failure_partition": primary}, indent=2))


if __name__ == "__main__":
    main()
