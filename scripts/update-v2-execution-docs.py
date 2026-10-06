"""Reconcile the current execution record without replacing historical evidence."""
from pathlib import Path

root = Path(__file__).resolve().parent.parent
roadmap = root / 'docs/roadmap/WIND_AGENT_V2.md'
rows = {
 'P0.1': '| P0.1 Chốt SHA + worktree state | MEASURED — dirty, chưa full acceptance | roadmap owner | `evidence/v2_execution/initial-state.json`, `ground-truth.json` | Ghi snapshot mới và giữ nguyên WIP của USER | SHA, hashes, dirty paths | Inventory không thay thế workspace correctness |',
 'P0.2': '| P0.2 Đếm quy mô kèm phương pháp | MEASURED | roadmap owner | `scripts/capture-v2-ground-truth.py`; `evidence/v2_execution/ground-truth.json` | Đếm LF physical lines trong 10 vùng source/test; ghi rõ exclusions và hash từng file | 37 workspace members, 20 manifests; LOC theo artifact | Có method + SHA/worktree; không gộp với LOC lịch sử khác phạm vi |',
 'P0.3': '| P0.3 Đếm bảng/index | IMPLEMENTED + LOCAL GATE PASS | persistence owner | `evidence/v2_execution/checks/schema-reconciled.log`; `BASELINE.json.persistence` | Apply 15 SQL migration vào SQLite thật, đọc sqlite_master; reconcile expected counts và giữ historical_persistence | 39 domain tables, 46 indexes | Gate đọc BASELINE.json, fail-closed khi drift; schema_versions tách riêng |',
 'P1.5': '| P1.5 Chốt baseline agent X | BLOCKED — provider endpoint unavailable | evaluation | `evidence/v2_execution/provider-status.json`; `checks/guard-p15_baseline.log`, `checks/guard-parallel_baseline.log` | Thêm provider-config/credential-env và workers 1..8; giữ 3 repeats, oracle/coverage/identity gates | score=null, baseline_accepted=false; model endpoints=[] | Không thay lỗi provider thành model FAIL; không promote P2/P4 khi thiếu baseline |',
 'P1.6': '| P1.6 CI benchmark tiers | PARTIAL — local offline verified, hosted NOT_VERIFIED | evaluation + CI owner | `evaluation/bench/ci_tiers.py`; `.github/workflows/ci.yml`; `evidence/v2_execution/ci/report.json` | PR smoke 7 task, nightly 31 VALID offline; release manual full VALID, 3 repeats, explicit credential/profile/model | Smoke 54/54 và nightly 241/241 instrument checks; agent score=null | Chưa chạy hosted CI/live release; offline gate không phải model quality |',
 'P2.3': '| P2.3 Capability catalog | IMPLEMENTED + LOCAL MAPPING GATE PASS | adapters + runtime | `infrastructure/adapters/wind-adapters/src/intelligence/architecture.rs:21`; `checks/catalog-area.log`; `scripts/check-capability-coverage.py` | Resolve exact crate membership từ generated catalog, gồm nested intelligence và shared apps root; exempt/foreign giữ root, không đoán owner | 33 covered, 4 declared exemptions; 4 mapping tests pass | CAPABILITY.toml là source, catalog --check; mapping không cấp permission |',
 'P3.1': '| P3.1 Durable raw facts và loss diagnostics | PARTIAL — existing store + diagnostic extension | router + persistence | `services/router/wind-model/src/application/profile_instrumentation.rs:192`; `migrations/sqlite/0015_model_request_attempts.sql`; `checks/model-final.log` | Expose observed/persisted/refused/unconfigured/tail evictions; NoAttemptSink không được coi durable | 4 adversarial counter tests pass; SQLite row reconciliation chưa đo | Sink acknowledgement không là row count/billing; counter zero không chứng nhận sink health |',
 'P3.2': '| P3.2 Instrument mọi model request | PARTIAL — gateway/runtime wiring verified, metadata chưa đầy đủ | router + runtime | `services/router/wind-model/tests/p3_2_profile_wiring.rs`; `runtime/wind-runtime/tests/p3_2_profile_runtime_wiring.rs`; `checks/runtime-profile-final.log` | Giữ success/failure/retry attempt recording; thêm read-only model_observability facade | 9 gateway tests + 2 runtime tests pass; cost/provenance/cancel completeness UNKNOWN | Không đổi routing; chưa có two-model live trace acceptance |',
 'P3.3': '| P3.3 Derived statistics rebuild | PARTIAL — existing replay API, production acceptance chưa đạt | router + persistence | `infrastructure/adapters/wind-adapters/src/persistence/model/attempt_replay.rs:111`; `:127`; `:144` | Preserve replay, explicit window completeness; không dựng identity/cost chưa lưu | Replay latency/error/tool metrics; identity/repair/escalation/cost chưa có | Thứ tự tie request_id trong fixture chưa chứng minh thứ tự live concurrent dispatch; cần reconcile raw/global order trước acceptance |',
 'P3.4': '| P3.4 Identity + sample confidence | PARTIAL — typed API verified, dispatch vẫn legacy | router | `services/router/wind-model/src/routing/model_profile/identity.rs:30`; `services/router/wind-model/src/routing/model_profile.rs:648`; `checks/model-final.log` | Tách identity/confidence module để qua file-size gate; giữ format key/API, không dual-write và không tự bịa agent/tool version | 18 identity tests pass; dispatch identity wiring chưa có | Identity metadata từ canonical request là contract change còn nợ; chưa dùng profile để AUTO route |',
 'P3.5': '| P3.5 Tool-arg denominator và unknown | PARTIAL — existing conditional denominator verified | router + execution | `services/router/wind-model/src/routing/model_profile.rs:662`; `services/router/wind-model/tests/p3_2_profile_wiring.rs`; `checks/model-final.log` | Giữ actual ToolEmission denominator và nullable usage | No-tool không vào denominator; missing usage không thành zero | Không suy policy deny thành malformed arguments; live completeness chưa nghiệm thu |',
 'P5.1': '| P5.1 Đo context cost | PARTIAL — read-model measurement API, chưa runtime campaign | context + agent | `agent/context/wind-context/src/measurement/mod.rs:1`; `checks/context-final.log` | Đo duplicate-read proxy, mutation-refresh coverage, freshness và churn; không đổi retrieval | 24 measurement tests; full wind-context 163 pass; tokens/task và refresh milliseconds còn thiếu | No attribution/no denominator → UNKNOWN; chưa production tap/A-B optimization |',
 'P7.1': '| P7.1 Chạy cùng bộ task theo mode | PARTIAL — report CLI + Claude arm, live NOT_RUN | evaluation | `evaluation/bench/run_parity.py`; `evaluation/bench/runner/claude_runner.py`; `evaluation/datasets/parity-protocol.json` | Offline compare A/B/C; Claude read-only isolated source-QA arm giữ actual model/attempt/billing UNKNOWN | Manifest comparison và missing-evidence report | Source QA không được claim coding parity; actual provider unavailable |',
 'P7.2': '| P7.2 Bóc sai khác | IMPLEMENTED + LOCAL REPORT CHECKS | evaluation | `evaluation/bench/parity.py`; `checks/parity-reconciled.log` | Primary model/tool/context/verification/harness/external/UNKNOWN; secondary overlap; collapse repeats theo task | Failure partition; external provider failure không biến model FAIL | 17 adversarial checks pass; live classification chưa nghiệm thu |',
 'P7.3': '| P7.3 Đo đánh đổi và uncertainty | PARTIAL — offline reporter, no equivalence campaign | evaluation | `evaluation/bench/parity.py`; `evaluation/bench/runner/check_parity.py`; `checks/parity-reconciled.log` | Wilson, paired McNemar, first-repeat distinct-task denominator; cost cần verified provider record | Paired delta, repeat disagreement, unknown ledger | McNemar không chứng minh equivalence; C budget chưa pin, cost-normalized score=null, không PARITY |',
}
text = roadmap.read_text(encoding='utf-8')
lines = []
for line in text.splitlines():
    key = line.split()[1] if line.startswith('| P') and len(line.split()) > 1 else None
    lines.append(rows.get(key, line))
text = '\n'.join(lines) + '\n'
text = text.replace('ADR hiện còn wording\n“ba output”/“5 trường”; cách áp dụng trong review này là ba **measurement**\noutput và thêm OWNER, không tạo nguồn sự thật thứ hai. Sửa ADR thuộc owner,\nkhông thực hiện trong review này.', 'ADR đã reconcile thành ba **measurement** output và sáu trường có OWNER; governance record không phải nguồn đo thứ hai.')
text = text.replace('Review này chỉ sửa Markdown và generated HTML,\nkhông sửa production, tests, CI, schema hoặc delegation.', 'Review lịch sử chỉ sửa tài liệu. Lượt thực thi 2026-10-05 mở rộng measurement/harness/CI; Phase 6 vẫn giữ ownership của USER.')
text = text.replace('- ADR-022 còn wording output/5 trường và các số stale; cần owner cập nhật\n  governance record, review này không sửa ADR ngoài scope đã cho phép.', '- ADR-022 đã cập nhật sáu trường; hosted CI và full model campaign vẫn chưa nghiệm thu.')
marker = '## Kết quả thực thi 2026-10-05'
if marker not in text:
    section = '''## Kết quả thực thi 2026-10-05

**Trạng thái: PARTIAL_WITH_EXTERNAL_BLOCKER, không phải hoàn tất V2.**
Checkout hiện tại dirty; snapshot/hashes và các lệnh thực chạy nằm trong
[`evidence/v2_execution`](../../evidence/v2_execution). Các record correctness
2026-10-03 bên dưới là lịch sử, không cộng vào test totals hiện tại.

Đã gọi bảy Claude CLI worker qua OpenRouter `stealth/space-bunny-alpha`.
Một worker thiết kế hoàn thành; sáu worker implementation dừng với lỗi endpoint.
Kiểm tra API độc lập ghi model vẫn có metadata nhưng `endpoints=[]`, messages
trả 404. Quota model không khôi phục được endpoint provider.
Sau khi USER yêu cầu chỉ dùng Claude CLI/OpenCode, toàn bộ sub-agent Codex đã
dừng. Các patch còn lại được root rà soát và kiểm thử cục bộ.

P1 baseline agent vẫn UNKNOWN: chưa đủ live run/coverage/repeats. P2 experiment,
P4 AUTO và P5 optimization chưa được promote; P6 thuộc USER. CI hosted run,
two-model telemetry campaign, identity raw schema và coding parity vẫn còn nợ.
Chi tiết acceptance và log ở `evidence/v2_execution/execution-report.json`.

---

'''
    text = text.replace('## North Star', section + '## North Star', 1)
roadmap.write_text(text, encoding='utf-8')
current = root / 'docs/roadmap/CURRENT_STATE.md'
text = current.read_text(encoding='utf-8')
if '## Lượt thực thi 2026-10-05' not in text:
    text = text.replace('# CURRENT_STATE — WindAgent V2\n', '''# CURRENT_STATE — WindAgent V2

## Lượt thực thi 2026-10-05

SHA/worktree và phương pháp đo hiện tại: `evidence/v2_execution/ground-truth.json`.
Worktree **dirty**, gồm WIP có trước và patch của lượt này; không được đọc header
“đã sạch” của snapshot lịch sử bên dưới làm hiện trạng.

SQLite hiện có **15 migrations / 39 domain tables / 46 indexes**, đo bằng apply
SQL vào SQLite và query sqlite_master. `BASELINE.json.persistence` đã reconcile,
record 14/38/44 được giữ trong `historical_persistence`. Member=37, manifest=20;
LOC có hash từng file và phạm vi riêng, không so trực tiếp với count cũ gồm spikes.

Baseline năng lực agent **BLOCKED** vì OpenRouter model không có endpoint.
Schema/catalog/architecture và các test measurement/harness có log riêng;
full workspace, hosted CI, AUTO và parity chưa nghiệm thu.
Xem `evidence/v2_execution/execution-report.json` để phân biệt pass, fail, timeout
và NOT_RUN, không cộng những run partial vào một tổng workspace.

## Snapshot lịch sử (không phải checkout hiện tại)
''', 1)
current.write_text(text, encoding='utf-8')
print('Updated roadmap/current-state; historical measurements preserved')
