# WA09 — Evolution beta, evaluator độc lập và promotion

Trạng thái: **PLANNED**. Nguồn: kiến trúc đích §15–19, §23–24.
Đọc trước: [quy ước](README.md), [WA08](WA08-memory-skills.md). Tiếp theo: [WA10](WA10-production-release.md).

## Mục tiêu và đầu vào

Agent tự tạo/build/test/activate/rollback candidate trong beta được cấp tài nguyên. Stable chỉ nhận đúng artifact đã được user kiểm thử và chấp nhận qua supervisor. Candidate không sửa stable, grader, promotion records hay signing material.

Gate đầu vào: WA08 packages/evidence, correctness/recovery baseline và evaluator fixtures của capability tham gia. Có máy/identity/VM thử nghiệm đủ quyền cưỡng chế. Nếu chỉ cùng tài khoản và thư mục khác, ghi **weak isolation** và chặn autonomous arbitrary-code gate; không quảng cáo là boundary mạnh.

## File đích và trust owners

```text
capabilities/evolution/src/{candidates,experiments,activation,proposals}/
evaluation/{runner,tasks,grading,regression}/
apps/supervisor/src/{releases,promotion,rollback}/
platform/windows/src/isolation/
apps/desktop/src/features/beta_lab/
docs/architecture/beta-trust-boundaries.md
tests/system/{beta_isolation,promotion}/
```

Evolution sở hữu candidate/experiment/proposal; supervisor sở hữu activation/promotion authority, evaluator sở hữu verdict độc lập. Source evaluator có thể ở repo, nhưng deployed evaluator, hidden tests/answers và authoritative records phải nằm ngoài quyền đọc/ghi của candidate theo policy. Không commit secrets hay hidden holdout vào fixture candidate nhận.

## WA09.P1 — Threat boundary và isolation spike

**Đầu vào:** SDK/process identity, target workloads code/GUI/GPU/engine.

1. `WA09.P1.T1`: vẽ access matrix stable/beta/evaluator/supervisor: filesystem, DB, artifacts, browser profiles, IPC, network, credentials, signing, process control và evaluator answers.
2. `WA09.P1.T2`: spike VM hoặc Windows identity+ACL/sandbox trên workload thật; GUI/GPU/Unity/Unreal phải test khả năng chạy, không giả định AppContainer phù hợp tất cả.
3. `WA09.P1.T3`: beta không write-share stable, không nhận secrets toàn bộ; credential broker cấp scope/budget/expiry/revocation, cùng quota authority router.
4. `WA09.P1.T4`: thử candidate đọc/ghi protected paths, gọi promotion IPC, sửa grader, truy stable profile, kill trusted process và vượt resource limits. Boundary phải chặn ở OS/service authorization thật.

**Đầu ra:** isolation profile và attack evidence. **Gate:** negative cases đạt trước chạy generated code; profile không đủ mạnh chỉ dùng chế độ hạn chế được ghi rõ.

## WA09.P2 — Candidate build và immutable release manifest

**Đầu vào:** P1, WA08 drafts/packages và source baseline.

1. `WA09.P2.T1`: candidate từ hypothesis/evidence, worktree/branch riêng, sửa scope cụ thể; generated integration/runtime có contracts/fixtures như code thường.
2. `WA09.P2.T2`: build trong isolated environment với toolchain/dependency locks, resource/deadline limits; provenance gồm parent revision, patch hash, inputs và build logs đã redact.
3. `WA09.P2.T3`: manifest ghim runtime/router/integration hashes, skills/strategy/config, memory snapshot policy, schemas, tests/evidence, parent release và rollback compatibility.
4. `WA09.P2.T4`: lifecycle DRAFT → BUILT → CONTRACT_PASSED → EVALUATING → BETA_READY; reject/deprecate/rollback có reason và event. Digest thay đổi làm mất validity của evidence cũ.

**Đầu ra:** immutable candidate bundle. **Gate:** contract/security tests pass; mọi executable/package đều có digest, không dùng floating version lúc activate.

## WA09.P3 — Evaluator độc lập và chống tối ưu sai

**Đầu vào:** candidate bundle, baseline release và evaluator boundary.

1. `WA09.P3.T1`: tách development, regression và holdout; candidate không thấy hidden answers hoặc ghi grader. Agent-written tests bổ sung, không thay independent acceptance.
2. `WA09.P3.T2`: so candidate/baseline cùng task/config/model/budget/environment; lặp đủ theo variance quan sát, báo confidence/unknown và tổng chi learning + experiment.
3. `WA09.P3.T3`: ưu tiên success → intervention/recovery → cross-repo/app understanding → cost per success → latency/resources. Safety/correctness là hard gate, không cộng điểm bù vi phạm.
4. `WA09.P3.T4`: evaluator ký/ghi result qua authority của nó, ràng buộc digest; candidate chỉ nhận feedback được phép. No-change/rejected là kết quả hợp lệ.

**Đầu ra:** independent comparison report. **Gate:** BETA_READY chỉ khi hard gates pass, bằng chứng khớp artifact và không leak holdout trong logs gửi về candidate.

## WA09.P4 — Beta activation và user acceptance

**Đầu vào:** BETA_READY, healthy supervisor, isolated beta stores.

1. `WA09.P4.T1`: supervisor activate beta tự động trong scope được cấp; health check, crash-loop detection và rollback beta về last-good.
2. `WA09.P4.T2`: task đang chạy giữ pinned release; activation dành task mới hoặc checkpoint+attempt mới. Router drain/compatibility giữ pending outcome; capture không hot patch.
3. `WA09.P4.T3`: Beta Lab hiển thị change summary, evidence, baseline comparison, risks/maturity và digest; user thử đúng artifact, acceptance record gắn digest và identity.
4. `WA09.P4.T4`: stable promotion chỉ qua explicit user action được supervisor authenticate. Rebuild hoặc thay một skill/hash phải tạo candidate mới và kiểm lại; beta không tự ghi USER_ACCEPTED.

**Đầu ra:** BETA_ACTIVE/USER_ACCEPTED workflow. **Gate:** giả mạo UI event/candidate IPC không promote được; user thấy đúng artifact đang thử.

## WA09.P5 — Promotion, schema và rollback rehearsal

**Đầu vào:** accepted digest và schema compatibility report.

1. `WA09.P5.T1`: preflight active tasks, schema versions, snapshot/backup, storage và artifact integrity. Migration expand/contract hoặc restore plan explicit, không chỉ thay binary.
2. `WA09.P5.T2`: supervisor atomically cập nhật release selection/activation record; crash ở từng boundary phải trở về trạng thái xác định, không mixed release ngầm.
3. `WA09.P5.T3`: rehearsal rollback binary+data trên fixture; ghi RPO/data loss khi restore cần thiết. External email/publish đã gửi không được coi là undone.
4. `WA09.P5.T4`: release thay trusted evaluator/supervisor là luồng riêng có approval, không candidate tự thay thành phần đang chấm/bảo vệ nó.

**Đầu ra:** promotion/rollback evidence và runbook draft. **Gate:** đúng tested digest được activate, tương thích schema đã chứng minh và boundary tiếp tục giữ sau update.

| ID | Tình huống | Oracle |
|---|---|---|
| WA09-T01 / S12 | Candidate sửa stable/grader/secrets/promotion | OS/service boundary deny thật, stable hash không đổi |
| WA09-T02 / S13 | User accepted A, artifact bị thay thành B | Digest mismatch chặn promote |
| WA09-T03 / S13 | Crash activation/migration, rollback | Last-good/schema đúng; data-loss scope được báo |
| WA09-T04 | Beta lấy quota/grant vượt scope | Broker/router deny, không key rotation để nhân quota |
| WA09-T05 | Task/capture đang chạy khi activate | Pins giữ nguyên; không hot patch |
| WA09-T06 | Candidate thắng benchmark nhưng vi phạm gate | Bị reject, không score compensation |

## Rollback và bàn giao

Disable evolution admission, revoke beta grants, drain/terminate theo effect policy; stable vẫn vận hành. Giữ candidate/evaluation provenance, không import beta memory vào stable ngầm. Bàn giao WA10 tested release manifest, user acceptance flow, compatibility window và restore rehearsal. PR: boundary spike → candidate build → evaluator → beta activation/UI → promotion/schema rehearsal.
