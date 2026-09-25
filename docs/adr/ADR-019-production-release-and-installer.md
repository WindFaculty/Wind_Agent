# ADR-019 — Production release, installer và vận hành phục hồi (WA10)

- Trạng thái: **accepted** (WA10 — 2026-09-18)
- Owner: supervisor (release selection/lifecycle) + installer/release tooling; platform sở hữu snapshot mechanics; capability owner reconcile business state
- Ngày: 2026-09-18
- Giai đoạn sử dụng: WA10 trở đi
- Nguồn: [ADR-018](ADR-018-target-v1-baseline.md), [ADR-011](ADR-011-bootstrap-and-deployment.md), [ADR-005](ADR-005-filesystem-artifact.md) (artifact), [ADR-012](ADR-012-schema-and-migration-lifecycle.md) (schema), [ADR-017](ADR-017-standalone-router-service-and-request-lifecycle.md), [installation](../operations/installation.md), `apps/supervisor/src/{bootstrap,updates,health,recovery,releases,rollback}.rs`, `evaluation/wind-evaluation/src/release/{mod,soak}.rs` — kế hoạch WA10 đã bị xoá khi dọn lại cây thư mục 2026-09

## 1. Vấn đề

WA00–WA09 đã khóa ownership, task lifecycle, integration gate, capture, engine/research, memory/skills và beta promotion. WA10 phải trả lời các câu hỏi còn lại trước khi phát hành production:

1. **Đóng gói và cài đặt:** layout installer, quyền cài, kiểm tra toàn vẹn artifact, và hành vi uninstall với dữ liệu người dùng.
2. **Nâng cấp:** làm sao nâng cấp atomic, migration schema an toàn, và xử lý task đang chạy mà không hot-patch.
3. **Backup/restore:** ai làm snapshot mechanics, restore vào đâu, và làm sao không replay blind external effect chưa rõ trạng thái.
4. **Vận hành sự cố:** dừng khẩn cấp không được phá audit trail; mỗi `IncidentKind` cần một đường phục hồi hữu hạn, ghi lại.
5. **Phát hành theo capability:** maturity từng capability quyết định nhãn production; thiếu evidence phải hạ nhãn, không được quảng cáo quá.

## 2. Ràng buộc

- **Một writer mỗi state/table group** (ADR-018); supervisor là writer duy nhất của release selection.
- **Schema forward-only, migration đã phát hành immutable** (ADR-012).
- **Không secret qua ranh giới sai**; `env://`/`secret://` là reference, không bao giờ value (ADR-001, ADR-017).
- **Không blind replay external effect**; effect `OUTCOME_UNKNOWN` phải được hold (ADR-007).
- **Không sửa artifact đã ký tại chỗ**; final distributable được kiểm thử nguyên trạng sau signing.
- **Not-Run/Blocked không phải pass**; capability thiếu evidence bị downgrade/disable, không gắn nhãn production.
- **User-scope installation**, không cần Administrator, không ghi machine-wide, không đè workspace người dùng.

## 3. Quyết định

### 3.1 Layout installer và cài user-scope

Installer (`scripts/install.ps1`) tách binaries/data/channels/logs/cache/versions; mặc định `%LOCALAPPDATA%\WindAgent`, config global ở `%APPDATA%\WindAgent\config`. Cài x64, không cần Admin, idempotent, không ghi vào source tree hay `<project>\.wind`. Uninstall (`scripts/uninstall.ps1`) mặc định **keep** dữ liệu; xóa data/backups chỉ khi người dùng chọn rõ (`DataPolicy::Remove`, backups cần opt-in riêng).

### 3.2 Xác minh artifact đã ký trước activation

Bootstrap verify digest/hash (`verify_artifacts`) và signature policy **trước khi start**; reject fail-closed với `INTEGRITY_FAILED`, `SIGNATURE_MISSING`, `NO_ARTIFACTS`, `UNHEALTHY`. Release manifest chỉ hợp lệ khi revision/config/artifact digest là thật. Không rebuild sau acceptance; ký bằng authority ngoài candidate.

### 3.3 Supervisor vs platform ownership

| Vùng | Owner | Ghi chú |
|---|---|---|
| Release selection, stable/beta, last-good, lifecycle, recovery quyết định | supervisor | một writer; `select_stable` atomic |
| Snapshot mechanics (DB/artifact/ledger) | platform | mechanics dùng chung, không policy phát hành |
| Business state reconcile (router/external effect) | capability owner | quyết định effect đã xong/chưa |

### 3.4 Upgrade atomic, expand/contract, drain/keep-pinned

`check_preconditions` kiểm manifest/digest, signature, backup, free disk và schema compatibility trước mọi mutation. Migration theo append-only/expand-contract; channel activation atomic. Task đang chạy được **drain** hoặc **keep-pinned**, không hot-patch; task không thể drain lẫn chạy dưới target thì block upgrade. Crash tại `DOWNLOAD/VERIFY/MIGRATE/ACTIVATE/HEALTH` phục hồi về cặp release/schema last-good.

### 3.5 Restore isolated + reconcile-before-resume

Restore vào vùng tách biệt, verify hash; invalidate lease/ownership generation; rebuild index; reconcile router/external effect trước resume. Nếu effect có thể đã gửi sau backup mà chưa rõ kết quả → giữ `OUTCOME_UNKNOWN` và `held_unknown`, tuyệt đối không dùng snapshot cũ để blind replay.

### 3.6 Emergency stop giữ operation ledger

`emergency_stop` terminate work đang chạy và revoke credential theo reference, nhưng `ledger_preserved = true` luôn luôn. Dừng việc không được phá audit trail; credential chỉ revoke/re-resolve qua `env://`/`secret://`.

### 3.7 Capability maturity gate

`aggregate_release` chỉ pass khi mọi scenario trong scope `PASS` và manifest hợp lệ. `NOT_RUN`/`BLOCKED` là critical unknown, không tính pass. Capability thiếu/fail evidence bị `Maturity::downgrade`; chạm `BLOCKED`/`DISABLED` thì vào `unsupported` và release notes ghi rõ. Chỉ `STABLE` (`is_production`) được gắn nhãn production.

## 4. Phương án đã cân nhắc

- **MSI/machine-wide install:** bác bỏ — cần Admin, tăng rủi ro và không cần cho CLI local (ADR-011).
- **Hot-patch khi nâng cấp:** bác bỏ — không có cặp release/schema nhất quán; thay bằng drain/keep-pinned.
- **Restore tự suy operation đã xong từ process exit code:** bác bỏ — dẫn tới blind replay; thay bằng query external state/ID hoặc hold `OUTCOME_UNKNOWN`.
- **Gắn nhãn production cho capability blocked để kịp release:** bác bỏ — vi phạm honesty; hard gates cho đường đang bật vẫn giữ.
- **Upgrade in-place không backup:** bác bỏ — `MISSING_BACKUP`/`INSUFFICIENT_DISK` là reject bắt buộc.

## 5. Ảnh hưởng

- **Packages:** `apps/supervisor` (release/lifecycle/recovery), platform snapshot mechanics, `evaluation/wind-evaluation/src/release` (gate/soak).
- **Artifacts:** `scripts/{install,package,release-gate,uninstall}.ps1`; package `wind-windows-x64.zip` + `SHA256SUMS`.
- **Vận hành:** runbook `docs/operations/` (chạm cài đặt/nâng cấp: [installation](../operations/installation.md)); support bundle `wind doctor --json` đã redact.
- **Phát hành:** release notes nêu maturity, known limits, supported versions, upgrade/rollback/data-loss và nơi xem diagnostics.

## 6. Invariants liên quan

1. Một logical request → một committed outcome (ADR-017).
2. Operation ledger được giữ qua emergency stop và restore.
3. Effect unknown bị hold `OUTCOME_UNKNOWN`, không blind replay (ADR-007).
4. Migration đã phát hành immutable, checksum fail-closed (ADR-012).
5. Không credential trong DTO/event/log/bundle (ADR-001, ADR-017).
6. Capability thiếu evidence không mang nhãn production (`Maturity` downgrade).
7. Signed artifact không bị sửa tại chỗ sau acceptance.

## 7. Evidence

- WA10 aggregation: `artifacts/evidence/target-v1/WA10/<run-id>/` (manifest.json, summary.md, log đã redact, artifact hashes).
- Gate: `scripts/release-gate.ps1`; suite scope: `rtk cargo test -p wind-evaluation --locked`.
- Scenario S01–S16 và maturity catalog là nguồn phân loại PASS/FAIL/BLOCKED/NOT_RUN.

## 8. Rollback và kết thúc chương trình

Khi release gate fail: giữ **last-good stable**, dừng rollout và sửa candidate mới; **không sửa artifacts đã ký tại chỗ**. Rollback theo schema/backup plan đã thử, **preserve operation ledger** và reconcile trước resume. Chỉ kết thúc WA10 khi có artifacts, runbooks, evidence bundle và acceptance tương ứng; kế hoạch WA10 tự nó không phải là chứng nhận production. Cải tiến sau release trở thành candidate mới với cùng gate.
