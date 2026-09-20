# TASK SPECIFICATION: WP06 — Recorder Native 1080p60

## 1. Thông tin nhiệm vụ
- **Task ID**: WP06-RECORDER-NATIVE-1080P60
- **Baseline Commit**: `eea879a907ae3d9da6d950d2861a6762ac7fcb32`
- **Target Repo**: Local repo tại `d:\code_ca_nhan\WindAgent`
- **Tài liệu nguồn**: `WindAgent_Product_Plan_eea879a_v1.md` (§7, §8 WP06, §10 AC12, AC14, AC15) và `product-audit-eea879a-20260920/FINDINGS.md` (FND-05).

## 2. Mục tiêu
Triển khai dây chuyền recorder native cho video 1080p60:
- Khắc phục FND-05: Đưa video output thành định dạng chuẩn (H.264 / MP4 / MKV) có thể giải mã độc lập bằng FFmpeg/ffprobe thật ngoài WindAgent, không chỉ nối byte container WSEG nội bộ (AC12).
- Triển khai Persistent Segment Store trên đĩa với atomic publish, checksum sha256 cho mỗi segment (5 giây mặc định).
- Cơ chế bảo vệ ổ đĩa (disk reserve) và phục hồi khi crash: Kill host hoặc recorder không làm hỏng các segment đã finalized (AC14).
- Quản lý audio track (WASAPI mic/loopback), đồng bộ timecode và đo lường clock drift (AC15).

## 3. Ràng buộc quan trọng (Strict Constraints)
1. **Khắc phục triệt để FND-05**: Không đổi đuôi file `.wseg` thành `.mp4` để báo cáo PASS. Phải sử dụng bộ giải mã FFmpeg 8.1.2 thật có sẵn trên máy làm oracle kiểm chứng (`ffprobe` + `ffmpeg -f null -` decode 0 lỗi).
2. **Không lấp đầy ổ cứng thật**: Kiểm thử disk threshold bằng virtual limit / mock reserve / test volume, không ghi tràn 36.7 GB còn lại của ổ C:.
3. **Giới hạn kiến trúc**: Giữ các file code production ≤ 1000 LOC.
4. Chạy `cargo check --workspace` và `cargo test` sạch trước khi bàn giao.

## 4. Các yêu cầu kỹ thuật chi tiết

### Yêu cầu 1: Persistent Segment Store & Atomic Publish (FND-05)
- Trong `integrations/capture/src/segments`:
  - Triển khai `DiskSegmentStore` lưu trữ các segment trên hệ thống file thật:
    - Mỗi segment (5s) được ghi vào file tạm (`.part`), sau đó flush và atomic rename sang file chính thức (`.mp4` hoặc `.mkv` hoặc `.seg`).
    - Tính toán và lưu kèm checksum sha256.
    - Cung cấp manifest theo dõi danh sách các segment đã finalize.
    - Check disk threshold: Khi dung lượng khả dụng dưới ngưỡng an toàn, dừng ghi và đánh dấu trạng thái dừng có lý do rõ ràng.

### Yêu cầu 2: Native Encoder / FFmpeg Muxer Bridge & Decode Oracle (AC12)
- Trong `integrations/capture`:
  - Tích hợp pipeline sinh / mux video 1080p60 chuẩn:
    - Sử dụng FFmpeg (gyan.dev v8.1.2 trên máy) hoặc hardware NVENC path (`h264_nvenc`) đã chứng minh ở WP00.
    - Export master file hoặc mux các segment thành video hoàn chỉnh đúng timebase và keyframe.
    - Kiểm chứng bằng external oracle: `ffprobe` xác nhận `1920x1080`, `60/1 fps`, `h264`, và `ffmpeg -i ... -f null -` decode toàn bộ file exit 0.

### Yêu cầu 3: Crash Isolation & Segment Survivability (AC14)
- Kiểm thử và đảm bảo tính bền vững:
  - Khi tiến trình recorder bị kill đột ngột: Toàn bộ các segment đã finalized trước đó vẫn nguyên vẹn và giải mã được 100%. Phần tail chưa finalize được cô lập và báo cáo dung lượng media bị mất cụ thể (≤ 5s).
  - Khi Host gặp sự cố: Quá trình ghi nhận media xử lý đúng theo spec, không phá hủy dữ liệu đang ghi.

### Yêu cầu 4: Audio Track & Clock Drift (AC15)
- Trong `integrations/capture/src/audio`:
  - Khung đồng bộ audio track với video frames theo monotonic timecode.
  - Xử lý mất thiết bị (device loss) không âm thầm chuyển thiết bị; đo lường và ghi nhận độ lệch clock drift (|A/V offset| ≤ 80ms).

### Yêu cầu 5: Bộ Test Hệ thống WP06 (`tests/system/wp06_recording.rs`)
Viết bộ test hệ thống kiểm chứng:
1. `test_ac12_recorder_1080p60_decode_oracle_pass`: Video segment / export được ffprobe và ffmpeg decode thành công 0 lỗi.
2. `test_ac14_crashed_tail_recovery_keeps_finalized_segments_decodable`: Kill giả định chỉ mất phần tail chưa flush, các segment cũ vẫn decode được.
3. `test_disk_reserve_threshold_prevents_disk_exhaustion`: Dưới ngưỡng reserve thì từ chối nhận thêm frame.
4. `test_persistent_segment_store_atomic_publish_and_manifest`: Verify atomic rename và checksum sha256.
5. `test_audio_drift_measurement_and_device_loss`: Đo lường độ lệch audio/video và phát hiện ngắt kết nối âm thanh.

## 5. Đầu ra bàn giao (Deliverables)
1. Các file mã nguồn sửa đổi trong `integrations/capture/`.
2. File test hệ thống `tests/system/wp06_recording.rs` đạt 100% pass.
3. Báo cáo Handover `.tasks/wp06_handover.md`.
