# TASK ASSIGNMENT: Worker 3 — Feature F10 & F11 Test Execution

## 1. Bối cảnh & Nhiệm vụ
- Bạn là **Worker 3 (OpenCode)** thực thi kiểm thử cho 2 nhóm tính năng:
  - **F10**: Tool execution pipeline (F10-01 đến F10-07).
  - **F11**: Verification và repair loop (F11-01 đến F11-06).
- **Ràng buộc bất biến**:
  - Không sửa đổi mã nguồn production logic.
  - Không chạy `git commit`, `git push`, `git reset`, `git clean`.
  - Chỉ dùng mock data, fake credentials, workspace test. Không gọi live API trả phí.
  - Khi chạy cargo, có thể dùng target dir riêng nếu cần: `$env:CARGO_TARGET_DIR="target/w3"`.

---

## 2. Chi tiết các ca kiểm thử cần thực hiện

### Nhóm F10:
1. **F10-01**: Tool read/write hợp lệ đi đầy đủ gate và có receipt/postcondition; sai tool/argument/schema bị reject trước effect.
   - Lệnh kiểm tra: `cargo test -p wind-adapters --test tool_pipeline`, `cargo test -p wind-adapters --test tool_ledger`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f10_01.log`.
2. **F10-02**: Deny/ask/allow theo policy; approval gắn operation/hash/principal/workspace, hết hạn hoặc dùng lại bị chặn.
   - Lệnh kiểm tra: `cargo test -p wind-adapters --test approval_flow`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f10_02.log`.
3. **F10-03**: Đổi resource sau approval/trước dispatch; revalidation chặn tác động lên đối tượng khác.
   - Lệnh kiểm tra: `cargo test -p wind-adapters --test p21_mutation_gate`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f10_03.log`.
4. **F10-04**: Persist PREPARED/DISPATCHING trước side effect; inject DB failure trước dispatch thì external effect count = 0.
   - Lệnh kiểm tra: `cargo test -p wind-adapters --test tool_pipeline -- dispatching` hoặc `gateway_pipeline`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f10_04.log`.
5. **F10-05**: Crash sau effect trước receipt; OUTCOME_UNKNOWN và reconciliation, không blind-replay effect non-idempotent.
   - Lệnh kiểm tra: `cargo test -p wind-adapters --test gateway_pipeline`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f10_05.log`.
6. **F10-06**: Timeout/output quá lớn/malformed receipt/plugin crash; output bounded, state trung thực, host sống.
   - Lệnh kiểm tra: `cargo test -p wind-adapters --test tool_pipeline -- timeout` hoặc `output_limit`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f10_06.log`.
7. **F10-07**: Skill script/MCP/browser/native plugin không gọi trực tiếp vượt execution gate; adapter probe chặn.
   - Lệnh kiểm tra: `cargo test -p wind-adapters --test p21_mutation_gate -- gate_bypass`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f10_07.log`.

### Nhóm F11:
1. **F11-01**: Compile pass nhưng acceptance fail; task không báo thành công.
   - Lệnh kiểm tra: `cargo test -p wind-agent --test completion`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f11_01.log`.
2. **F11-02**: Verify command sai scope/không chạy test/test runner trả 0 nhưng không có test; không coi là chứng minh yêu cầu.
   - Lệnh kiểm tra: `cargo test -p wind-adapters --test verification`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f11_02.log`.
3. **F11-03**: Test failure tạo feedback chứa command/exit/output/evidence; agent sửa rồi kiểm tra lại trong budget.
   - Lệnh kiểm tra: `cargo test -p wind-adapters --test p20_verification_targets`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f11_03.log`.
4. **F11-04**: Lặp cùng patch/lệnh không tiến bộ; loop detector chặn, không đốt budget vô hạn.
   - Lệnh kiểm tra: `cargo test -p wind-runtime --test p20_verification_auto`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f11_04.log`.
5. **F11-05**: Dependency test thiếu hoặc môi trường không có; kết quả phân biệt blocked/unverified với fail nghiệp vụ.
   - Lệnh kiểm tra: `cargo test -p wind-adapters --test p21_acceptance`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f11_05.log`.
6. **F11-06**: Candidate sửa test để che bug; independent oracle vẫn phát hiện yêu cầu chưa đạt.
   - Lệnh kiểm tra: `cargo test -p wind-adapters --test p21_acceptance -- oracle`.
   - Bằng chứng lưu: `artifacts/feature-validation/run_20260918_v1/evidence/f11_06.log`.

---

## 3. Đầu ra yêu cầu
- Lưu kết quả chi tiết từng case vào `artifacts/feature-validation/run_20260918_v1/results_f10_f11.json` theo schema:
  `[{"case_id": "...", "feature_id": "...", "priority": "...", "implementation_status": "IMPLEMENTED", "test_level": "...", "execution_environment": "windows-real", "status": "PASS|FAIL|BLOCKED|NOT_RUN", "expected": "...", "actual": "...", "evidence_paths": [...], "attempt_results": [...]}]`
- Ghi nhận các lệnh đã chạy kèm exit_code vào `artifacts/feature-validation/run_20260918_v1/commands.jsonl`.
- Báo cáo tóm tắt số lượng PASS / FAIL / BLOCKED.
