# TASK SPECIFICATION: WP00 — Kiểm toán đường chạy và khóa baseline (M0)

## 1. Thông tin nhiệm vụ
- **Task ID**: WP00-AUDIT-M0
- **Baseline Commit**: `eea879a907ae3d9da6d950d2861a6762ac7fcb32`
- **Target Repo**: Local repo tại `d:\code_ca_nhan\WindAgent`
- **Tài liệu nguồn**: `WindAgent_Product_Plan_eea879a_v1.md` (Đặc biệt: Mục 2, Mục 8 WP00, và Phụ lục A).

## 2. Mục tiêu
Thực hiện kiểm toán toàn diện trạng thái codebase, runtime wiring, test claims cũ, probe môi trường Windows và model/provider theo đúng hướng dẫn tại **Phụ lục A** của `WindAgent_Product_Plan_eea879a_v1.md`.
Biết chính xác những gì đã chạy được thật, những gì chỉ là contract/fixture, và ghi nhận đầy đủ khoảng cách (gap) trước khi bắt đầu triển khai code sản phẩm.

## 3. Ràng buộc quan trọng (Strict Constraints)
1. **KHÔNG sửa production code** trong task này. Đây là task kiểm toán độc lập.
2. **KHÔNG dùng git reset/clean/stash/checkout** đè lên working tree hiện tại. Giữ nguyên HEAD và trạng thái repo.
3. Tạo một thư mục riêng để lưu kết quả audit: `product-audit-eea879a-<timestamp>` (ví dụ: `product-audit-eea879a-20260920`).
4. **KHÔNG log API key, secret, cookie** hoặc thông tin nhạy cảm vào bất kỳ file báo cáo nào. Redact mọi secret trước khi ghi log.
5. **Offline mặc định**: Không spam API trả phí. Không tự động gọi paid live requests nếu chưa có quota/pricing bounds rõ ràng.
6. Không dùng kết quả PASS của mock/fixture để kết luận "tính năng đã chạy thật ở runtime". Luôn phân loại rõ ràng: `statically_wired` / `runtime_observed` / `fixture_only` / `not_found_in_search_scope`.

## 4. Các bước thực hiện chi tiết

### Bước 1: Khóa Baseline & Repo State
- Chạy:
  - `git rev-parse --show-toplevel`
  - `git rev-parse HEAD`
  - `git status --porcelain=v1`
  - `git show --no-patch --format=fuller eea879a907ae3d9da6d950d2861a6762ac7fcb32`
- Ghi lại commit SHA, dirty state, branch vào `BASELINE.json`.

### Bước 2: Code Map & Phân tích Runtime Wiring
- Khảo sát dependency:
  - `cargo metadata --format-version 1 --no-deps --locked`
  - `cargo tree -p wind-runtime -e normal,build`
  - So sánh riêng với dev-dependencies của `runtime/wind-runtime/Cargo.toml`.
- Đọc và trace luồng code từ các entrypoint:
  - `apps/cli`, `apps/host`, `apps/desktop`, `apps/supervisor`
  - `protocol/control`, `runtime/wind-runtime/src/control`, `runtime/wind-runtime/src/composition`
- Trace hành trình một goal coding:
  - Goal text -> session/turn/task -> worker -> router/model -> tool/integration -> effect -> verifier -> artifact.
  - Ghi rõ điểm nối còn thiếu (missing link) giữa TaskCreate/TaskStart và CodingLoop.
- Khảo sát các integration:
  - `desktop` (UI Automation backend vs bridge contract)
  - `browser` (Playwright backend, method Type, click/download)
  - `capture` (WSEG container, WGC, WASAPI, SegmentStore)
  - `unreal`, `unity`, `blender`, `meshy`
- Ghi log đọc file vào `READ_LOG.csv` và kiến trúc kết nối vào `RUNTIME_WIRING.md`.

### Bước 3: Kiểm tra 9 nghi vấn có căn cứ (FND-01 đến FND-09)
Trả lời chi tiết từng nghi vấn và lập bảng `FINDINGS.md`:
- **FND-01**: Wiring sản phẩm: Crate nào trong dev-dependencies thực tế thiếu production registration?
- **FND-02**: Task control: Session facade có submit goal vào CodingLoop thật không?
- **FND-03**: Host accept: Vòng serve_connection đồng bộ có chặn client thứ 2 (health/cancel) không?
- **FND-04**: Idempotency control: Cache key có kèm payload digest không? Lưu memory hay persistent?
- **FND-05**: Recording WSEG: Có bộ mã hóa H.264/HEVC/AV1 native thật không hay chỉ nối byte WSEG fixture?
- **FND-06**: Plugin lifecycle: `ensure_running` có spawn process OS thật không?
- **FND-07**: Browser contract: Thao tác Type có truyền text không? Download có quản lý receipt không?
- **FND-08**: Router multi-model/xKiro: Duplicate provider check xử lý thế nào khi cấu hình nhiều model?
- **FND-09**: Meshy/Blender/VS Code bridge: Trạng thái hiện tại trong repo là gì?

### Bước 4: Kiểm toán Test Claims cũ (168 test cases F01-F26)
- Đọc dữ liệu trong `artifacts/feature-validation/run_20260918_v1/`:
  - `results_f18.json`, `suite_summary.json`, inventory, acceptance mapping.
- Phân loại rõ:
  - Bao nhiêu case chạy thật trên OS/native?
  - Bao nhiêu case chỉ là mock/contract/in-memory?
  - Có test nào exit 0 nhưng chạy 0 assertions/tests không?
- Lập ma trận `CAPABILITY_MATRIX.csv`.

### Bước 5: Probe Môi trường Windows & Công cụ Ngoại vi
- Thu thập thông số thực tế của máy Windows 11 hiện tại:
  - Windows version, OS build
  - rustc, cargo version
  - CPU, RAM, GPU/driver/VRAM, disk free space
  - Độ phân giải màn hình chính, scale factor/DPI
  - Kiểm tra các phần mềm đã cài: VS Code, Edge, Blender, Unreal Engine, Unity, FFmpeg/ffprobe. (Chỉ probe phiên bản/đường dẫn, KHÔNG cài mới phần mềm nặng).
- Ghi lại toàn bộ vào `MACHINE_AND_PROVIDER_PROBES.md`.

### Bước 6: Chạy kiểm thử có mục đích (Targeted Baseline Tests)
Chạy các bộ test baseline và ghi nhận lệnh, exit code, số lượng pass/fail/ignored vào `TEST_EVIDENCE.jsonl`:
- `cargo test -p wind-runtime --test control_plane --locked`
- `cargo test -p wind-host --test control_e2e --locked`
- `cargo test -p wind-runtime --test integration_gate --locked`
- `cargo test -p wind-runtime --test integration_gate_browser --locked`
- `cargo test -p wind-runtime --test integration_gate_desktop --locked`
- `cargo test -p wind-runtime --test recording_gates --locked`
- `cargo test -p wind-capture --lib --locked`

### Bước 7: Kế hoạch điều chỉnh & Báo cáo tổng hợp
- Lập `PLAN_DELTAS.md`: Những điều chỉnh cần thiết cho lộ trình WP01-WP14 dựa trên phát hiện audit.
- Lập `SUMMARY_FOR_CHATGPT.md`: Bản tóm tắt đầy đủ (2.000 - 4.000 từ) tự chứa toàn bộ bằng chứng, top findings, matrix native vs fixture, missing links và khuyến nghị cho WP01.

## 5. Đầu ra bắt buộc (Deliverables)
Thư mục `product-audit-eea879a-<timestamp>/` phải chứa đầy đủ 9 files:
1. `BASELINE.json`
2. `READ_LOG.csv`
3. `RUNTIME_WIRING.md`
4. `CAPABILITY_MATRIX.csv`
5. `FINDINGS.md`
6. `TEST_EVIDENCE.jsonl`
7. `MACHINE_AND_PROVIDER_PROBES.md`
8. `PLAN_DELTAS.md`
9. `SUMMARY_FOR_CHATGPT.md`

## 6. Tiêu chí nghiệm thu độc lập (Acceptance Gate: BASELINE_AUDITED)
1. Thư mục audit được tạo với đủ 9 artifacts đúng định dạng và nội dung trung thực.
2. Không có file production nào bị sửa hoặc xóa ngoài ý muốn.
3. Tất cả các test evidence trong `TEST_EVIDENCE.jsonl` có đầy đủ command, exit code, count, timestamp.
4. `CAPABILITY_MATRIX.csv` và `FINDINGS.md` phản ánh chính xác các gap (FND-01 đến FND-09).
