# WP09 — Handover: Meshy API Và Quản Lý Asset (AC19)

## 1. Định Danh
- **Task ID**: `WP09-MESHY-ASSET-MANAGEMENT`
- **Milestone**: `M4 — Meshy API và quản lý asset`
- **Baseline Git SHA**: `eea879a907ae3d9da6d950d2861a6762ac7fcb32`
- **Candidate**: working tree chưa commit, dựng trên baseline (có thay đổi `Cargo.toml`/`Cargo.lock` để thêm crate mới).
- **Acceptance**: `AC19`; Product Plan §3.2, §4.4, §WP09 (dòng 520–534), §10.

## 2. Phạm Vi & Kiến Trúc
Crate mới: `integrations/wind-integration-meshy/` (đúng một trong hai vị trí §3 đề xuất), công khai qua `wind_integration_meshy`.

```text
client.rs        MeshyApiKey (redacted), submit body, parse response/status, map 401/402/429
transport.rs     MeshyTransport / AssetFetcher ports + TaskStatus/AssetUrl/FetchError
request.rs       AssetBrief, MeshyRequest, AssetKey (prompt_digest, art_style, topology)
task.rs          MeshyTaskState (Submitted/Polling/Succeeded/Failed/NeedsAttention),
                 MeshyTaskRecord, MeshyTaskStore + Memory/File (JSON, atomic rename)
budget.rs        MeshyBudget — sổ credit RIÊNG, tách hoàn toàn LLM token budget
manifest.rs      AssetManifest (sha256/file, credits, rights/provenance, revisions)
download.rs      AssetDownloader: tải + hash + refresh URL hết hạn từ task status
cache.rs         AssetCache: reuse theo key hoặc asset_id
orchestrator.rs  MeshyOrchestrator: submit -> persist -> poll -> download -> manifest -> cache
tool.rs          ToolDefinition (IdempotentWrite, key=asset_key) + handshake SDK
fixture.rs       FixtureTransport / FixtureFetcher — deterministic, không network/credit
error.rs         MeshyError typed + code()
hash.rs          sha256_hex
```

Adapter thật (reqwest) đặt đúng tầng adapter để giữ `forbidden_imports` sạch:
`adapters/wind-adapters/src/meshy/{mod,transport}.rs` — `ReqwestMeshyTransport` và
`ReqwestAssetFetcher` implement port của crate domain (dùng tokio current-thread runtime
như `providers::openrouter`). Crate domain **không** import `reqwest`/`tokio`/SQLite.

Ràng buộc kiến trúc: mọi file `.rs` mới ≤ 400 LOC (healthy band), không tên file
blacklist, `cargo test -p wind-architecture-tests` sạch 100%.

## 3. Hành Vi Trước → Sau
- **Trước**: chưa có tích hợp Meshy, chưa có state machine/persist task id, chưa có
  xử lý AC19, chưa có manifest/sha256, cache, budget riêng hay mapping lỗi HTTP.
- **Sau**:
  1. **AC19 — không nhân bản paid task**: `submit` gửi tối đa **một** create mỗi brief key.
     Submit timeout (`SubmitOutcomeUnknown`) ⇒ lưu `NeedsAttention` (không có id) và trả về,
     **không retry**. `resume` chỉ poll `external_task_id` đã persist, **không bao giờ** gọi
     submit; `reconcile_task_id` adopt id tìm được ngoài luồng mà không tạo request.
     Test part B mô phỏng host restart: `transport.submit_calls() == 0`.
  2. **Vòng đời**: create → persist id → poll `IN_PROGRESS` → `SUCCEEDED` → tải GLB + texture
     → băm SHA-256 từng file → sinh `AssetManifest` (task id, model/API version, credits,
     rights evidence, revisions) và xác minh lại hash trên đĩa.
  3. **URL hết hạn**: fetch trả 403/410 ⇒ gọi lại `GET /v2/text-to-3d/{id}` để lấy fresh URL
     và tải lại (giới hạn 1 lần/URL), **không** gọi create mới (`submit_calls == 1`).
  4. **Cache & ngân sách**: hit cache theo `(prompt_digest, art_style, topology)` hoặc
     `asset_id` ⇒ 0 credit; `MeshyBudget` từ chối submit vượt trần bằng
     `MeshyError::BudgetExceeded` trước khi chạm provider.
  5. **Lỗi HTTP**: 401/402/429/timeout → typed error riêng (`code()`), không loop retry;
     chỉ `RateLimited` mang `retry_after_secs` và `is_retryable() == true`.
  6. **Secret isolation**: `MeshyApiKey` không có `Serialize`, `Debug` in `MeshyApiKey(***)`;
     key chỉ được borrow để tạo header, không vào manifest/error/log.

## 4. Files Đã Đọc / Đã Thay Đổi
- **Đọc**: `WindAgent_Product_Plan_eea879a_v1.md` (§3.2/§4.4/§WP09/§10); `integrations/wind-integration-sdk/src/{contract,effect,conformance,handshake,error}.rs`; `apps/cli/src/deps.rs`; `tests/architecture/*`; `adapters/wind-adapters/src/providers/openrouter.rs`; `runtime/wind-runtime/Cargo.toml`; `tests/system/wp08_schedule_recovery.rs`; `.tasks/wp08_handover.md`.
- **Thêm mới**: `integrations/wind-integration-meshy/{Cargo.toml,README.md,ARCHITECTURE.md,src/*.rs}` (14 file src); `adapters/wind-adapters/src/meshy/{mod.rs,transport.rs}`; `tests/system/wp09_meshy_asset.rs`; `.tasks/wp09_handover.md`.
- **Sửa**:
  - `Cargo.toml` (thêm workspace member + workspace dependency `wind-integration-meshy`);
  - `Cargo.lock` (crate mới; `cargo generate` tự cập nhật);
  - `adapters/wind-adapters/Cargo.toml` (+ `wind-integration-meshy`), `adapters/wind-adapters/src/lib.rs` (+ `pub mod meshy;`);
  - `runtime/wind-runtime/Cargo.toml` (+ dev-dep `wind-integration-meshy`, + test target `wp09_meshy_asset`);
  - `apps/cli/src/deps.rs` (policy `wind-integration-meshy`; cho phép edge tới nó từ `wind-adapters`/`wind-runtime`);
  - `runtime/wind-runtime/tests/dependency_rules.rs` (bổ sung `wind-capture` vào allowlist — entry này đã thiếu sẵn sau WP06, không do WP09).

## 5. Tests Đã Chạy Thực Tế
Môi trường: Windows, `rust-toolchain` workspace (1.97.1), không cần credential/API thật.

| Command | Kết quả | Ghi chú |
|---|---|---|
| `cargo check -p wind-integration-meshy` | PASS, 0 warning | |
| `cargo check --workspace --locked` | PASS, sạch | |
| `cargo test -p wind-integration-meshy --locked` | **19 passed / 0 failed** | unit + doctest |
| `cargo test -p wind-runtime --test wp09_meshy_asset --locked` | **5 passed / 0 failed** | 0.02s |
| `cargo test -p wind-architecture-tests --locked` | **100% PASS** | 7 suite |
| `cargo clippy -p wind-integration-meshy --locked --all-targets` | 0 warning | |
| `cargo test -p wind-runtime --test dependency_rules --locked` | 2 passed | sau khi bổ sung `wind-capture` |

5 kịch bản hệ thống (`tests/system/wp09_meshy_asset.rs`):
1. `test_ac19_submit_timeout_preserves_external_id_and_never_duplicates_paid_task`
2. `test_meshy_task_lifecycle_create_poll_download_verify`
3. `test_expired_url_refreshes_from_task_status_without_re_rendering`
4. `test_asset_cache_reuse_and_distinct_meshy_budget`
5. `test_http_error_mappings_401_402_429_produce_explicit_states`

## 6. Bằng Chứng & Artifact
- Test 1A: timeout ⇒ `submit_calls=1`, record `NeedsAttention`, `external_task_id=None`, spent=0.
- Test 1B: restart ⇒ `resume` chạy `poll` trên `task_paid_1`, `submit_calls=0`.
- Test 2: manifest 2 file, `files[0].sha256 == sha256(model_bytes)`, `verify_files()` OK, `total_bytes` khớp.
- Test 3: `expired.glb` gọi 1 lần (403), `fresh.glb` gọi 1 lần, `submit_calls=1`, `poll_calls=2`.
- Test 4: chạy lại cùng brief ⇒ `RunOutcome::Reused`, spent không đổi; budget 5 bị từ chối với `BudgetExceeded{limit:5,requested:20}`, `submit_calls=0`.
- Test 5: 401/402/429 trả `code()` tương ứng, mỗi lần 1 submit, state `Failed`.
- LOC file mới: lớn nhất `orchestrator.rs` 330 dòng (≤ 400 healthy), adapter transport 210, system test 387.

## 7. Giới Hạn / Unknown
- Chưa có `MESHY_API_KEY` thật trên máy: **live acceptance = `BLOCKED_EXTERNAL`**. Toàn bộ CI/gate chạy trên `FixtureTransport`/`FixtureFetcher` (deterministic, 0 credit). `ReqwestMeshyTransport::from_env()` sẵn sàng khi có key.
- Persist task dùng JSON file (atomic `rename`) để mô phỏng restart; có thể chuyển sang repository SQLite trong `wind-adapters` + migration mà không đổi trait `MeshyTaskStore`.
- Cache là in-memory; nếu cần bền vững, thay `AssetCache` bằng store tương ứng, giữ nguyên ngữ nghĩa reuse.
- Chưa có lệnh CLI/host wiring UI cho Meshy; crate + port đã sẵn để composition root đấu vào.

## 8. Chi Phí & Rollback
- **Cost delta**: 0 USD — không gọi API/model/network (fixtures); không đụng vào LLM token budget.
- **Rollback**: xóa `integrations/wind-integration-meshy/`, `adapters/wind-adapters/src/meshy/`, `tests/system/wp09_meshy_asset.rs`; revert các sửa `Cargo.toml`/`Cargo.lock`, `apps/cli/src/deps.rs`, `runtime/wind-runtime/Cargo.toml` và `dependency_rules.rs`.
- **Next dependency**: WP10 (Blender interchange) tiêu thụ `AssetManifest`/asset files của WP09; WP11 dùng manifest revision cho scene/shot.
