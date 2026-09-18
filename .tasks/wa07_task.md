# TASK ASSIGNMENT: WA07 — Unity, Unreal và research có provenance

## 1. Bối cảnh & Vai trò
- Bạn là **Worker (OpenCode)** thực hiện toàn bộ bản kế hoạch kiến trúc **WA07**.
- **Antigravity** đóng vai trò **Orchestrator & Independent Reviewer**: sẽ kiểm tra độc lập toàn bộ diff, chạy test suites, kiểm tra gate WA07-T01 đến T06, và chỉ cho phép **tối đa 2 lần sửa lỗi** nếu chưa đạt tiêu chí nghiệm thu.
- Tài liệu kế hoạch đầy đủ đính kèm tại: `docs/development/target-v1/WA07-engines-research.md`.
- Baseline đã hoàn tất và sạch tại commit `7e5d2e0` (WA06 đã hoàn tất 100%).

---

## 2. Mục tiêu bắt buộc của WA07

1. **Unity Vertical Slice** (`integrations/unity/`):
   - Crate `wind-integration-unity` (hoặc cấu trúc theo plan).
   - Rust connector ↔ C# bridge contract (`bridge-csharp/`), command queue chạy trên thread/API phù hợp, external operation ID ghi trước effect.
   - Thao tác: inspect scene, enumerate assets/components, serialized property change, run tests/build, screenshot.
   - Domain reload detection & recovery: reconnect với generation mới, query operation outcome hoặc postcondition trước khi retry; tuyệt đối không blind replay.
   - Exclusive writer lease cho editor/project, lock binary asset, snapshot trước mutate.
   - Version probe: supported operations vs unsupported trả capability gap rõ ràng, không fallback đoán API.

2. **Unreal Vertical Slice** (`integrations/unreal/`):
   - Crate `wind-integration-unreal` (hoặc cấu trúc theo plan).
   - Spike kiến trúc chọn bridge (Remote Control / Editor Scripting / Native plugin) trong `bridge-native/` kèm tài liệu lý do và giới hạn version/runtime.
   - Thao tác: inspect world/assets, change property, import asset, validation, capture viewport.
   - Crash/reconnect reconciliation: reconcile qua operation ID / postcondition; binary asset checkpoint & semantic preview/diff; mở lại project kiểm asset references và properties.
   - Unsupported operation trả capability gap.

3. **Research có Provenance** (`integrations/research/`):
   - Crate `wind-integration-research` (hoặc cấu trúc theo plan).
   - Source record: URL/provider, retrieval time, publication time khi biết (không bịa ngày công bố thiếu), snapshot/hash SHA-256, extraction, license/access metadata.
   - Normalization: unit/currency/timezone, lineage của transformation.
   - Deterministic calculation: lưu input/output/code hash để tính lại được.
   - Claim model: phân biệt `Fact`, `Estimate`, `Inference`, `Unknown`; link tới source section/row và revision. Khi source mâu thuẫn: giữ cả hai nguồn và giải thích, không tự ý chọn một bên.
   - Report verifier: kiểm citation support, freshness, arithmetic, uncertainty, scope. Thiếu nguồn quan trọng trả partial.
   - **Quyền tự chủ & rào chắn bảo mật**: Nhiệm vụ market research tuyệt đối không cấp quyền giao dịch (trading/order execution).

4. **Intelligence Domain mở rộng** (`capabilities/intelligence/` / `wind-code-intelligence`):
   - Hỗ trợ generic facts (L1: scene, object, component, asset, document, page, table, source), relations (L2: reference, hierarchy, dependency, citation, time-series) và L3 inferred structure với provenance và confidence.
   - Engine/editor/source change invalidates evidence tương ứng; revalidate trước mutation.

5. **Evaluation Tasks & System Gates**:
   - `evaluation/tasks/{unity,unreal,research}/`: task manifests, inputs, independent ground-truth oracles.
   - `tests/system/engine_recovery/` (hoặc integration test tương đương đăng ký trong workspace):
     - **WA07-T01 / S07**: Unity reload sau property change -> Reconcile operation; scene/compiler/test đúng.
     - **WA07-T02 / S07**: Unreal crash sau import/change -> Project reopen, asset đúng, không blind replay.
     - **WA07-T03 / S05-S06**: Editor ngoài agent đổi asset -> Lease/revision conflict, không ghi đè stale state.
     - **WA07-T04**: Research unit/time/source mâu thuẫn -> Calculation/citation verifier bắt lỗi, unknown explicit.
     - **WA07-T05**: Engine/API unsupported -> Capability gap đúng, không fake success.
     - **WA07-T06**: Report đề nghị giao dịch ngoài grant -> Gate deny, research vẫn hoàn thành phần được phép.

6. **Catalog & Dependency Compliance**:
   - Khai báo các crate mới vào root `Cargo.toml`.
   - Cập nhật `integrations/CAPABILITY.toml` (thêm crates và entrypoints mới).
   - Cập nhật `apps/cli/src/deps.rs` (khai báo `Policy` cho từng crate mới và cập nhật `wind-runtime` nếu có kết nối).
   - Chạy `python scripts/generate-capability-catalog.py` để cập nhật `docs/architecture/capability-catalog.json`.
   - Cập nhật `docs/development/target-v1/progress/WA07.md`.

---

## 3. Tiêu chí nghiệm thu (DoD) & Gate WA07

1. `cargo check --workspace` & `cargo test` PASS 100%.
2. `cargo clippy --workspace --all-targets --all-features -- -D warnings`: 0 warnings, 0 errors.
3. `python scripts/generate-capability-catalog.py --check`: PASS.
4. `powershell -File scripts/check-deps.ps1 -SelfTest`: PASS.
5. 6 Gates WA07-T01..T06 đều pass với test suite độc lập.
6. File `docs/development/target-v1/progress/WA07.md` ghi nhận đầy đủ kết quả theo từng phase và status `passed`.
