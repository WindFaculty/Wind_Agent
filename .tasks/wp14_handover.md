# WP14 — Handover: Private Release v1, Installer & Operations (Milestone M6)

## 1. Định Danh
- **Task ID**: `WP14-RELEASE-V1-INSTALLER-OPERATIONS`
- **Milestone**: `M6 — Release cá nhân, vận hành và hoàn thiện`
- **Baseline Git SHA**: `eea879a907ae3d9da6d950d2861a6762ac7fcb32`
- **Candidate**: working tree chưa commit, dựng trên baseline (kế thừa các thay đổi WP01–WP13 chưa commit).
- **Tài liệu tham chiếu**: `WindAgent_Product_Plan_eea879a_v1.md` §3.3 (`CODING-ACCEPT`, dòng 138–149),
  §WP14 (dòng 591–603), §5/§10 (dòng 599, 652) và `.tasks/wp14_task.md`.
- **Vị trí**:
  - `apps/supervisor/src/bundle.rs` — UserScopeBundle, DependencyDetector, PrivateReleaseManifest, InstallationManager.
  - `apps/supervisor/src/updates.rs` — mở rộng bằng `upgrade_bundle` (snapshot backup + migrate + rollback).
  - `apps/supervisor/src/runbook.rs` — DiagnosticExporter + OperationalRunbook (6 incident).
  - `apps/supervisor/src/holdout.rs` — CodingHoldoutSuite, PilotTask, PilotGrader, HoldoutEvaluationReport.
  - `SUPPORT_MATRIX.md` (root repo) + `tests/system/wp14_release_v1.rs`.

## 2. Phạm Vi & Kiến Trúc
Mở rộng crate `apps/supervisor` (không thêm dependency production mới; chỉ `tempfile` làm dev-dependency cho unit test):

```text
bundle.rs   UserScopeBundle (root %LOCALAPPDATA%\WindAgent, bin/ + config/ + data/ + logs/ +
            backups/ + recordings/ + projects/, 4 executable wind-desktop/host/router/supervisor.exe);
            DependencyDetector -> DependencyReport (Windows 11 build, GPU, FFmpeg, Edge, VS Code,
            Blender, Unreal, Unity Hub, Rust toolchain) với does_not_require_rust_toolchain();
            PrivateReleaseManifest {1.0.0, eea879a.., StableProductReady, UnsignedPrivateV1, pins};
            SignaturePolicy::{UnsignedPrivateV1, AuthenticodeSigned}; InstalledState (version+schema);
            InstallationManager.install()/uninstall(UninstallDataPolicy::{KeepUserData, PurgeAllData});
            copy_tree/list_files/clear_directory (fs helper cho upgrade).
updates.rs  giữ nguyên toàn bộ WA10 (check_preconditions/apply_update/uninstall_plan/DataPolicy) và
            thêm: UpgradeHealth {Healthy, Failed}; BackupSnapshot {backup_id, from_version, from_schema,
            root, files}; BundleUpgradeRequest {from/to version, from/to schema, crash_during_activation,
            health}; BundleUpgradeOutcome; upgrade_bundle() — snapshot trước, migrate data/schema.json,
            activate install-state, rollback nếu crash/health fail; installed_state()/install_state_path().
runbook.rs  DiagnosticExporter (disk/quota/active tasks/probes; redact() 100% secret);
            OperationalRunbook.handle() cho 6 incident: HungTask (watchdog cancel), QuotaExhausted (429:
            park + release worker slot + backoff), SessionExpired (re-login, không dump credential),
            LowDisk (< reserve: warn + pause large writes), VersionSkew (protocol_compatible), ProviderOutage
            (auto fallback model).
holdout.rs  PilotCategory (8 loại); PilotTask::pilot_set() = 12 task pilot; GraderBoundary sealed
            (evaluation/grader/, tests/holdout/, materials/wp14/pilot/); PilotGrader.grade() độc lập;
            CodingHoldoutSuite::run_pilot_fixture() + evaluate(); HoldoutEvaluationReport (pass_rate,
            human_rescues, false_successes, tokens, cost, within_budget, meets_threshold).
```

Ràng buộc kiến trúc: file mới nhỏ nhất `holdout.rs` 379 LOC, lớn nhất `bundle.rs` 825 LOC (review band
700–1000, dưới ngưỡng fail 1000; các file production khác trong repo cũng ở band này); không tên file
blacklist; `architecture-debt.toml` giữ nguyên rỗng; `cargo test -p wind-architecture-tests --locked` sạch 100%.

## 3. Hành Vi Trước → Sau
- **Trước**: crate `wind-supervisor` chỉ có lifecycle WA03 + release/promotion/rollback WA09–WA10 (in-memory);
  chưa có user-scope bundle, chưa dò dependency máy thật, chưa có private manifest/installer, chưa có
  upgrade thật trên đĩa với backup + migrate + rollback, chưa có diagnostic exporter/runbook 6 incident,
  chưa có coding holdout độc lập, chưa có `SUPPORT_MATRIX.md`.
- **Sau**:
  1. **Bundle + dependency detection thật**: `DependencyDetector::detect()` dò đúng máy host — Windows 11
     build 26200, GPU `NVIDIA GeForce RTX 5060 Laptop GPU`, `ffmpeg version 8.1.2`, Edge, VS Code, Blender
     4.5, Unreal `UE_5.8`, Unity Hub; Rust toolchain chỉ được ghi nhận `required = false`
     (`does_not_require_rust_toolchain() == true`).
  2. **Private manifest + installer**: digest bundle verify bằng SHA-256 thật; policy
     `UnsignedPrivateV1`; cài vào user-scope; uninstall `KEEP_USER_DATA` chỉ xóa `bin/`, giữ
     projects/recordings/config/backups; `PURGE_ALL_DATA` xóa toàn bộ root.
  3. **Upgrade v1→v2 + rollback tự động**: snapshot tự động vào `backups/upgrade-1.0.0-to-1.1.0/snapshot`;
     migrate `data/schema.json` 1→2; crash giữa activation hoặc health fail ⇒ khôi phục đúng version 1.0.0,
     schema 1, `projects/hero.wind` còn nguyên; upgrade sạch ⇒ commit v2/schema 2, dữ liệu không đổi.
  4. **Diagnostics + runbook**: 429 quota ⇒ park task + release worker slot + backoff; low disk ⇒ pause
     large writes; export redact 100% `sk-...`, `sessionid=...`, `hunter2`, `Bearer ...` thành `[REDACTED]`
     (path hợp lệ và id task vẫn giữ).
  5. **Coding holdout độc lập**: 12/12 task (`BUG_FIX`, `FEATURE_SMALL`, `REFACTOR`, `TEST_REPAIR`,
     `MULTI_FILE_CHANGE`, `RECOVERY`, `REPO_ONBOARDING`, `TOOL_ERROR_HANDLING`) PASS qua fixture
     deterministic ⇒ pass rate 100% ≥ 80%, 0 human rescue, 0 false-success, 13 242 token, $0.60 ≤ $20.
     Grader bị seal: sửa `evaluation/grader/` fail; claimed-success sai hidden test bị ghi `false_success`.
  6. **`SUPPORT_MATRIX.md`** mô tả đúng capability/phiên bản/máy (Windows 11, RTX 5060, FFmpeg 8.1.2,
     Blender 4.5.12 LTS, Unreal 5.8.2, Unity Hub, VS Code, Edge), ghi rõ phần chưa chứng minh
     (clean profile/VM, Authenticode, Unity live batchmode).

## 4. Files Đã Đọc / Đã Thay Đổi
- **Đọc**: `.tasks/wp14_task.md`; `WindAgent_Product_Plan_eea879a_v1.md` §3.3/§5/§10/§WP14;
  `apps/supervisor/src/{lib,main,baseline,bootstrap,releases,rollback,recovery,health,promotion,updates,args}.rs`;
  `apps/supervisor/Cargo.toml`; `apps/cli/src/deps.rs`; `tests/architecture/*.rs`;
  `crates/wind-architecture-tests/src/lib.rs`; `tests/system/wp13_unity_slice.rs`; `tests/system/installation/gates.rs`;
  `tests/system/upgrade/gates.rs`; `tests/system/restore/gates.rs`; `services/router/wind-router/src/budget.rs`;
  `runtime/wind-runtime/Cargo.toml`; `kernel/wind-kernel/src/macros.rs`.
- **Thêm mới**:
  - `apps/supervisor/src/bundle.rs`
  - `apps/supervisor/src/runbook.rs`
  - `apps/supervisor/src/holdout.rs`
  - `tests/system/wp14_release_v1.rs`
  - `SUPPORT_MATRIX.md`
  - `.tasks/wp14_handover.md`
- **Sửa**:
  - `apps/supervisor/src/updates.rs` (+ snapshot/backup/migrate/rollback harness).
  - `apps/supervisor/src/lib.rs` (+ 3 module + re-export tường minh).
  - `apps/supervisor/Cargo.toml` (+ dev-dependency `tempfile`).
  - `runtime/wind-runtime/Cargo.toml` (+ test target `wp14_release_v1`).

## 5. Tests Đã Chạy Thực Tế
Môi trường: Windows 11 build 26200, toolchain `cargo 1.97.1`.

| Command | Kết quả | Ghi chú |
|---|---|---|
| `cargo check --workspace --locked` | PASS, 0 error | clean |
| `cargo test -p wind-supervisor --locked` | **44 passed / 0 failed** | gồm 12 unit test mới của WP14 |
| `cargo test -p wind-runtime --test wp14_release_v1 --locked` | **5 passed / 0 failed** | 5 kịch bản bắt buộc |
| `cargo test -p wind-architecture-tests --locked` | **100% PASS** | file_size/module_boundaries/public_surface/forbidden_imports/dependency/cyclic |
| `cargo clippy -p wind-supervisor --all-targets --locked` | 0 warning | lint sạch |

5 kịch bản hệ thống (`tests/system/wp14_release_v1.rs`):
1. `test_dependency_detection_and_user_scope_bundle_integrity`
2. `test_clean_install_and_uninstall_data_retention_policy`
3. `test_upgrade_with_backup_and_automatic_rollback_on_health_failure`
4. `test_operational_diagnostics_and_secret_redacted_export`
5. `test_coding_holdout_evaluation_and_support_matrix`

## 6. Bằng Chứng & Artifact
- **Host probe thật** (in ra khi chạy `--nocapture`):
  - `Windows 11 present=true version="build 26200"`
  - `NVIDIA GPU present=true version="NVIDIA GeForce RTX 5060 Laptop GPU"`
  - `FFmpeg present=true version="ffmpeg version 8.1.2-full_build-www.gyan.dev"`
  - `Microsoft Edge present=true path="C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"`
  - `VS Code present=true path="C:\Users\Admin\AppData\Local\Programs\Microsoft VS Code\Code.exe"`
  - `Blender present=true path="C:\Program Files\Blender Foundation\Blender 4.5\blender.exe"`
  - `Unreal Engine present=true path="C:\Program Files\Epic Games\UE_5.8\Engine\Binaries\Win64\UnrealEditor.exe"`
  - `Unity Hub present=true path="C:\Program Files\Unity Hub\Unity Hub.exe"`
  - `Rust toolchain present=true version="rustc 1.97.1"` nhưng `required=false` → app không cần Rust để chạy.
- **Digest integrity**: pin 4 executable `wind-desktop/host/router/supervisor.exe` bằng `sha256_hex` thật;
  `manifest.verify(observed).verified == true`; đổi 1 byte → `verified == false`.
- **Manifest đọc lại**: `PrivateReleaseManifest::read_from(root) == manifest` (byte-for-byte).
- **Uninstall**: `KEEP_USER_DATA` → `bin/` rỗng, `projects/video.wind`, `recordings/take1.mp4`,
  `config/settings.json`, `backups/snapshot.zip` còn; `PURGE_ALL_DATA` → `root.exists() == false`.
- **Upgrade**: health fail → `committed=false, rolled_back=true, active_version=1.0.0, active_schema=1`,
  `schema.json` chứa `"schema_version":1`, `projects/hero.wind=="hero-bytes"`; crash → rollback tương tự;
  sạch → `committed=true, active_schema=2`, `schema.json` chứa `"schema_version":2`, dữ liệu nguyên vẹn.
- **Redaction**: `report.redactions == 4`; JSON support bundle không chứa `sk-live-abcdef`,
  `sessionid=abc`, `hunter2`, `eyJhbGciOi`; vẫn chứa `[REDACTED]`, `C:/Users/khoa/Edge/Profile`, `render-42`.
- **Holdout**: `[WP14] holdout: 12/12 passed (100.0%), 13242 tokens, $0.60`.

## 7. Giới Hạn / Unknown
- **Cài đặt trên clean profile/VM chưa chạy**: luồng install/uninstall/upgrade được kiểm trong root tạm
  biệt lập trên chính máy reference, không phải trên Windows profile/VM sạch (đúng ghi chú trong
  `SUPPORT_MATRIX.md`). Đây không phải fake PASS — phạm vi được công bố rõ.
- **`%LOCALAPPDATA%\WindAgent` thật không bị chạm**: mọi test dùng `tempfile` root; installer chỉ thao tác
  trên root được truyền vào.
- **Unity live batchmode**: vẫn `[WP13][BLOCKED_EXTERNAL]` (chưa có Editor binary), kế thừa từ WP13.
- **Holdout là fixture deterministic**, không gọi model thật: pass rate 100% phản ánh harness + reference
  solutions, không phải kết luận ngang đối chứng Codex/Claude (đúng tinh thần §3.3).
- **`bundle.rs` 825 LOC** nằm trong review band 700–1000 (không vi phạm ngưỡng 1000); có thể tách module
  `host_probe`/`bundle_fs` ở milestone sau nếu muốn < 700.
- **Uninstall `PURGE_ALL_DATA` xóa cả `backups/`** theo đúng định nghĩa "xóa sạch" của task; `KEEP_USER_DATA`
  luôn giữ backups.

## 8. Chi Phí & Rollback
- **Cost delta**: 0 USD — không gọi API/model/network; chỉ logic in-process + file tạm deterministic +
  probe host cục bộ (`reg`/`cmd ver`/`nvidia-smi`/`rustc --version`).
- **Rollback**: xóa `apps/supervisor/src/{bundle,runbook,holdout}.rs`, `tests/system/wp14_release_v1.rs`,
  `SUPPORT_MATRIX.md`; revert `apps/supervisor/src/{lib,updates}.rs`, `apps/supervisor/Cargo.toml`,
  `runtime/wind-runtime/Cargo.toml`. Không có thay đổi schema dữ liệu thật, không migration production.
- **Next dependency**: milestone sau có thể chạy clean Windows profile/VM cho install/onboarding/key-store,
  và wiring `SUPPORT_MATRIX.md` vào CI để chặn overclaim capability.
