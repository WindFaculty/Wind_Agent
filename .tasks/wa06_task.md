# TASK ASSIGNMENT: WA06 — Recording độc lập và phục hồi theo segment

## 1. Bối cảnh & Vai trò
- Bạn là **Worker (OpenCode)** thực hiện toàn bộ bản kế hoạch kiến trúc **WA06**.
- **Antigravity** đóng vai trò **Orchestrator & Independent Reviewer**: sẽ kiểm tra độc lập toàn bộ diff, chạy test suites, kiểm tra gate WA06-T01 đến T05, và chỉ cho phép **tối đa 2 lần sửa lỗi** nếu chưa đạt tiêu chí nghiệm thu.
- Tài liệu kế hoạch đầy đủ đính kèm tại: `docs/development/target-v1/WA06-recording.md`.
- Baseline đã hoàn tất và sạch tại commit `c6c48c5` (WA05 đã hoàn tất 100%).

---

## 2. Mục tiêu bắt buộc của WA06

Capture, encode và mux độc lập với giao diện Desktop và vòng lặp LLM:
- Segment đã finalize sống sót qua crash; tail chưa xong báo đúng `recovery_required`, không gắn toàn file "thành công" giả.
- Bounded memory và backpressure drop policy rõ ràng, không làm cạn kiệt RAM/disk.
- Giữ nguyên 100% invariants và baseline WA01/WA02/WA03/WA04/WA05.

---

## 3. Các giai đoạn thực thi (Chi tiết từ WA06.P1 đến WA06.P5)

### Giai đoạn P1 — Spike thiết bị và contract recording
- Xây dựng `integrations/capture/` (hoặc `integrations/wind-capture`):
  - Hợp đồng session: start, pause, resume, stop, status, marker idempotent.
  - Phân tầng quality profiles, bounded buffers, disk reserve threshold.
  - Định nghĩa metadata: hash, duration, time span, codec, segment IDs, monotonic timestamps, drops/drift.

### Giai đoạn P2 — Capture worker và Bounded Media Pipeline
- Khởi động Capture Worker độc lập với model loop:
  - Bounded queues cho video frames và audio samples; drop policy minh bạch khi bị backpressure.
  - Audio routes có grant riêng (WASAPI / mic / system audio), theo dõi drift và monotonic sync.
  - Xử lý pause/resume không gây nhiễu loạn timeline.

### Giai đoạn P3 — Segment ledger và Crash Recovery
- Vòng đời segment: `writing` -> `finalized` -> `verified`. Staging và atomic publish theo storage contract.
- Cơ chế phục hồi sau crash: Đối soát manifest và file thực tế; đoạn dở dang (tail) gắn cờ `recovery_required`.
- Tự động dừng và finalize an toàn khi dung lượng đĩa xuống dưới ngưỡng dự phòng (low disk reserve threshold).

### Giai đoạn P4 — Recording UI và Export
- Tích hợp UI trong `apps/desktop/src/features/recording/`: target picker, consent/grants, profile, start/pause/stop.
- Export an toàn: Ghép từ các finalized segments thành artifact xuất khẩu, giữ nguyên evidence gốc.
- Retention chính sách: Tôn trọng tham chiếu từ task/lesson/evaluation.

### Giai đoạn P5 — Soak và Resource Contention (Gates WA06-T01 đến T05)
- Xây dựng test suite kiểm thử:
  - **WA06-T01 (S08)**: Kill capture giữa segment -> Finalized segments decode được; tail báo `recovery_required`.
  - **WA06-T02 (S15)**: Đĩa xuống dưới ngưỡng dự phòng -> Stop/finalize có reason, không silently truncate.
  - **WA06-T03**: UI/host crash -> Recording tiếp tục theo grant; automation pause.
  - **WA06-T04**: Thay đổi target/audio/GPU -> State rõ ràng, không tự ý chuyển microphone/màn hình ngầm.
  - **WA06-T05**: Long soak & resource contention -> Bộ nhớ bounded, drop/drift nằm trong ngưỡng profile.
- Cập nhật `docs/development/target-v1/progress/WA06.md`.

---

## 4. Tiêu chí nghiệm thu (DoD) & Gate WA06

1. `cargo check --workspace` & `cargo test` PASS 100%.
2. `cargo clippy --workspace --all-targets --all-features -- -D warnings`: 0 warnings, 0 errors.
3. `python scripts/generate-capability-catalog.py --check`: PASS.
4. `powershell -File scripts/check-deps.ps1 -SelfTest`: PASS.
5. File `docs/development/target-v1/progress/WA06.md` ghi nhận đầy đủ kết quả theo từng phase và status `passed`.
