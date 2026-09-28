# Kế hoạch hoàn thiện `features/recording`

Trạng thái: **P0–P3 + đợt vá cuối đã xong** (2026-09-28). Báo cáo gốc:
[`docs/audit/2026-09-28/01-recording.html`](docs/audit/2026-09-28/01-recording.html).

## 0. Kết quả — đo, không ước

```text
                                                  trước      sau
cargo test -p wind-capture                            47  →     190
system gate (recording_gates + wp06_recording)        10  →      10 ✓
architecture gates (7 file)                                     7/7 ✓
clippy (wind-capture --all-targets)                  1 warn → 0 issue ✓
generate-capability-catalog.py --check                  ok →     ok ✓
cargo check --workspace                                              ✓
wind-capture theo inventory                        5.730  → 14.310 loc
```

Rủi ro `crit`: **11 → 3**. `high`: **15 → 9**. 18 dòng sổ rủi ro đánh dấu
`✅ ĐÃ SỬA`; 32 dòng còn lại không có dấu đó và vẫn đang mở. Con số lấy từ
chính khối JSON của báo cáo, đếm bằng script.


### Đã đóng

| Nhóm | Cụ thể |
|---|---|
| **Fail-open trong oracle** | `total_frames == 0` / `finalized_segments == 0` trả `Err` ("undefined") thay vì PASS; ép `drift_ms as u32` cắt cụt → so sánh `u64` |
| **Lỗi tool ≠ dữ liệu hỏng** | `native::recover` dùng `?`; thiếu file vẫn là finding, oracle lỗi thì abort |
| **Mất dữ liệu** | Id segment lấy từ store, không từ counter → hết cả 2 đường đụng id. `publish` chặn thay thế. File published mất manifest row giờ hiện thành orphan thay vì biến mất |
| **Verify** | Fail thì đánh dấu **và persist**; `Verified` sống qua restart |
| **Idempotency** | Khoá `(operation, request_id)`; `pause` rồi `stop` cùng id giờ thực sự dừng |
| **`start` xoá recording** | `CaptureError::RecordingExists` |
| **Receipt nói dối** | `ControlReceipt.replayed` → 3 nhánh phân biệt được; `NoEffect` sai nghĩa đã bỏ |
| **Schema tự chặn mình** | `input_schema`/`output_schema` khớp code; enum sai → `Invalid` |
| **Pin FFmpeg** | `discover()` fail-closed khi major ≠ 8 hoặc banner không chứng minh major |
| **Bền vững** | `sync_all` manifest tmp trước rename; `strip_suffix`; export so sha256 |
| **Nợ tài liệu** | 5 claim sai đã sửa; `capture_session` → `recording_state`; `inventory.py` resolve snake_case → CamelCase |
| **P2 — nối sản phẩm** | `[[bin]] wind-capture-plugin` (tiến trình riêng) + `config/integrations.toml`; `Capability::ScreenCapture`/`AudioCapture`; `ResourceKind::Screen`/`Audio`/`Recording`; gate map `"screen"`/`"audio"`/`"recording"`; launcher forward `WIND_FFMPEG`/`WIND_FFPROBE`; `ToolPipeline::with_integration_tools` + wiring trong `runtime_builder` |
| **P3 — backend thật** | `src/wgc/` — WGC qua `windows-capture` 2.0.1 (monitor, window, crop region), WASAPI qua `wasapi` 0.24.0 (mic + loopback). **Đã chạy thật:** 2560x1600 RGBA 30/1 fps → `h264_nvenc`, ffprobe xác nhận `nb_frames=45`, `ffmpeg -f null -` exit 0; mic 48 480 mẫu / 1 010 ms / 48 kHz / 2ch |

### Đợt vá cuối — phát hiện lớn nhất

`wgc/` — backend quay thật — **không có caller nào ngoài test của chính nó**. Và
`worker/recording.rs` (đường control plane) ghi vào segment
`frame.sequence.to_le_bytes()` + `frame.timestamp_ms.to_le_bytes()`: **16 byte
metadata mỗi frame, không phải video**. Nghĩa là `capture.start` từ trước đợt
này sinh ra file toàn số thứ tự, trong khi `compatibility.md` quảng bá
`SUPPORTED` cho WGC.

Đã sửa bằng `SegmentSource` (`src/worker/recording.rs`): enum hai arm, không
generic, không trait. `Synthetic` giữ nguyên byte-for-byte (CI không có màn
hình), `Real` gọi `wgc::run` và publish MP4 thật **nguyên văn** qua
`SegmentLedger::finalize_container` — không bọc `WSEG`, vì bọc thì `ffprobe` không
đọc được và invariant 9 cấm đúng thứ đó.

### 3 `crit` còn lại

| Vấn đề | Vì sao còn |
|---|---|
| Disk reserve chưa có probe thật | `wind-capture` **không được phép** depend `wind-platform` (`apps/cli/src/deps.rs:444-449`). Store đã có `with_free_space_probe`; chỗ cắm là `runtime/wind-runtime/src/course/pipeline.rs:363` (nơi được phép). Đến lúc đó `low_disk` mới chặn được ghi trên đường thật |
| `AvSyncMonitor.samples` và ledger không có trần | Đều chưa có caller; thêm trần trước khi thêm caller |
| `TargetKind` không mang trong grant resource | Gate mint grant/lease từ `ResourceRequirement` tĩnh, không có template per-call theo kind. Thêm nó làm grant identity ≠ lease identity và mọi `capture.start` fail closed — đã thử, đã quay lại. Lỗ hổng typo đã đóng ở tầng parse (`target_kind` lạ → `InvalidRequest`) |

### 9 `high` còn lại

Đã sửa trong đợt này: encoder probe chức năng, path sanitize cho `SegmentId`,
`remove_published` cho `DiskSegmentStore`, `container::validate` trong export,
remux lẫn container thật bị từ chối **có tên** thay vì `VerificationFailed`,
`append` không còn đọc toàn bộ buffer, retention có tác dụng thật.

Còn lại:

| Vấn đề | Vì sao còn |
|---|---|
| `WGC → WASAPI → WGC` fault `STATUS_ACCESS_VIOLATION` | Guard **giữ nguyên**. 14 cấu hình chạy sạch (kể cả đúng plan đó) nhưng Windows event log cho thấy 43 sự kiện `0xc0000005` trước đó trong chính phiên hôm nay — đó là "đã ngừng tái lập", không phải "không bao giờ". Một máy, một phiên, không xác định được nguyên nhân thay đổi |
| `AvSyncMonitor` unbounded | Chưa có caller |
| `simulate_crash_tail` là `pub` | Nằm trong API release |
| `CaptureAdapter` hard-code `InMemorySegmentStore` | `capture.start` qua adapter chỉ ghi RAM |
| Không có UI | `apps/desktop` chưa phụ thuộc `wind-capture`; `RecordingView` còn là stub; `RecordingState` bị khai lần thứ |

Việc nhỏ khác: digest pin cho `wind-capture-plugin.exe`, và
`WIND_CAPTURE_FAULT_POINT` chưa nằm trong `FORWARDED_ENV`.

### Ghi chú thẳng thắn

`tests/architecture/file_size.rs` đỏ vì
`features/film/resolve/wind-integration-resolve/src/inapp.rs` 1058 LOC. File đó
**không thuộc đợt làm việc này** (git không ghi thay đổi, HEAD vẫn
`7164cf455dde`). Các file của `wind-capture` đã dưới trần.

## 1. Chẩn đoán trong một câu

`wind-capture` là một **contract kit 5.730 dòng làm đúng phần cơ chế** — state
machine, publish nguyên tử, oracle FFmpeg ngoài, không một byte media nào đi qua
control plane. Nhưng **sản phẩm chưa tồn tại**: không có backend quay màn hình,
adapter không được register ở đâu, model không nhìn thấy tool nào, và
`wind-security` chưa có khái niệm quyền quay màn hình.

Số đo đã chạy trên máy này:

```text
python scripts/generate-capability-catalog.py --check    → up to date (20 capability)
python docs/audit/inventory.py --capability features     → 10 crate, 30.214 loc, 261 unit test, 16 gate test
cargo test -p wind-capture --locked -- --test-threads=1 → 47 passed
cargo clippy -p wind-capture --locked --all-targets     → 0 error, 1 warning (useless_vec trong #[cfg(test)])
cargo test -p wind-runtime --features system-gates \
  --test recording_gates --test wp06_recording --locked -- --test-threads=1 → 10 passed
ffmpeg -version                                            → 8.1.2-full_build-www.gyan.dev
```

Cả 10 system gate xanh. **Và không một frame màn hình nào tồn tại trong bất kỳ
test nào** — `media/mod.rs:134-141` dựng hình bằng `testsrc2` và
`media/mod.rs:142-149` dựng tiếng bằng `sine`.

## 2. Bốn chặn, xếp theo thứ tự phải mở

Mỗi chặn là một điều kiện cần, không phải một lựa chọn. Không mở chặn 1 thì
làm 2–4 chỉ tạo ra một pipeline hoàn chỉnh ghi ra video mẫu thử.

| # | Chặn | Bằng chứng | Mở bằng |
|---|---|---|---|
| 1 | **Backend quay màn hình không tồn tại** | `media/mod.rs:134-149`, `Cargo.toml:10-20` không có dependency Windows | Thay nguồn `lavfi` bằng WGC + WASAPI |
| 2 | **`Capability` cho screen chưa tồn tại** | `wind-security/src/broker/capability.rs:18-44` — 7 biến thể, không có screen | Thêm biến thể + map trong `grants_for` |
| 3 | **`CaptureAdapter` không được register** | 11 hit, tất cả trong crate; `integrations.rs:284-308` chỉ register `ProcessPlugin` | Theo kiến trúc đã chốt ở P2-3 |
| 4 | **Model không thấy schema** | `pipeline/mod.rs:184-187` chỉ đọc registry tĩnh 28 tool | Cho `ToolPipeline` nhận schema từ host |

Chặn 2 nằm **ngoài capability này** và là cái rẻ nhất trong bốn cái. Nên làm nó
song song với chặn 1, không phải sau.

## 3. Kế hoạch theo phase

Mỗi mục gọi được tên file và kiểu việc, đủ để giao cho người khác làm. Thứ tự
ưu tiên: sai hành vi → dễ hỏng → nợ tài liệu → tuỳ chọn.

### P0 — Sửa những thứ đang hỏng (không thêm tính năng) — ✅ XONG

Ba việc, tất cả là "hệ thống đang tự khai thành công khi không có gì".

| Việc | File:line | Ghi chú | Trạng thái |
|---|---|---|---|
| Ba nhánh fail-open trong oracle trả `Err` thay vì PASS | `src/profile.rs:167-171`, `src/profile.rs:185-190` | `total_frames == 0` → drop 0% PASS; `finalized_segments == 0` → coverage 100% PASS | ✅ + 3 test |
| `decode_oracle` lỗi không được biến thành "dữ liệu hỏng" | `src/native/mod.rs:244-246` | `.unwrap_or(false)` → dùng `?` | ✅ + 2 test |
| Vá mất dữ liệu ở ledger | `src/segments/mod.rs:315-332`, `src/segments/disk.rs:186-193` | Id lấy từ store thay vì counter; `publish` chặn thay thế | ✅ + 3 test |

Không làm: `read_manifest_file` vẫn trả `Ok(vec![])` khi manifest 0 byte. Vì id
giờ lấy từ store, hậu quả chỉ còn là mất metadata chứ không còn mất segment —
nên nó thuộc P4, không gấp.

**Gate:** đã chạy — 84 test, clippy 0, fmt sạch, 10 system gate xanh.

### P1 — Vá những thứ dễ hỏng khi ai đó chạm vào — ✅ XONG

| Việc | File:line | Trạng thái |
|---|---|---|
| Nối `PINNED_FFMPEG_MAJOR` vào runtime | `src/media/mod.rs:26-32,70-94` | ✅ + 4 test |
| Sửa schema adapter cho khớp code đọc | `src/adapter.rs:41-101,185-225` | ✅ + 4 test |
| `start` trên recording terminal trả `RecordingExists` | `src/worker/mod.rs:164-176` | ✅ + 1 test |
| Khoá idempotency thành `(operation, request_id)` | `src/control/mod.rs:46-89` | ✅ + 2 test |
| `export` so `sha256` nguồn | `src/segments/export.rs:63-69` | ✅ + 1 test |
| Báo cáo orphan published + persist verdict verify | `src/segments/recovery.rs:88`, `src/segments/mod.rs:402-427` | ✅ + 3 test |
| `sync_all` file manifest tmp + `strip_suffix` | `src/segments/disk.rs:265-270,290` | ✅ + 1 test |
| Test cho guard `SegmentNotWriting` | `src/segments/mod.rs:521-538` | ✅ |
| `Verified` sống qua reopen | `src/segments/mod.rs` (test) | ✅ |
| `ControlReceipt.replayed` để 3 nhánh phân biệt được | `src/control/recording.rs:168-212` | ✅ + cập nhật 2 test adapter |
| `NativeRecorder` cũng lấy id từ store | `src/native/mod.rs:69-85,133` | ✅ + 2 test |
| `native::recover` quét cả published orphan | `src/native/mod.rs:331-352` | ✅ |

Ngoài danh sách, sửa thêm vì phát sinh: `worker::stop` không còn hard-code
`applied: true`; `verify_finalized` nhận `&mut dyn SegmentStore` để persist được;
`tests/system/recording/gates.rs` dùng id mới cho nhánh emergency-stop (id cũ giờ
bị từ chối đúng) và thêm assertion id đã dừng không bị tái sử dụng.

**Gate:** 47 unit test + 10 system gate + clippy. Sau P1, số dòng sổ rủi ro `high`
phải giảm, không giữ nguyên.

### P2 — Nối capability vào sản phẩm — ⏸ CHỜ QUYẾT ĐỊNH

Có **một quyết định kiến trúc phải chốt trước**: capture chạy ở tiến trình riêng
hay in-process.

| | (a) Giữ invariant "tiến trình riêng" | (b) Bỏ invariant, chấp nhận in-process |
|---|---|---|
| Việc | Thêm `[[bin]]` cho `wind-capture` implement SDK server + một entry trong `config/integrations.toml` | Sửa `prepare_plugin` để nhận adapter in-process |
| `prepare_plugin` | Không đụng — tái dùng `ProcessPlugin` sẵn có | Phải sửa `integrations.rs:274-311` |
| Isolation | Giữ được | Mất |
| Chi phí | Thấp | Trung bình |

**Khuyến nghị: (a).** Rẻ hơn và giữ được isolation mà `ProcessPlugin` đã cung
cấp. Nhưng đây là quyết định sản phẩm — chốt trước khi viết dòng đầu tiên.

Một việc ở P2 **không phụ thuộc quyết định trên**, nên làm được ngay:
`wind-security` chưa có capability screen (`capability.rs:18-44`, `ALL` chỉ có 7
biến thể). Không có nó thì mọi lệnh `capture.*` đều `Denied` dù adapter đã
register. Đây là mắt xích nhỏ nhất trong cả chuỗi.

Sau khi chốt:

| Việc | File:line |
|---|---|
| Thêm `Capability` cho screen capture vào `wind-security` | `runtime/security/wind-security/src/broker/capability.rs:18-44` |
| Map `"screen"` / `"audio"` trong `grants_for` (hiện rơi vào nhánh `Denied`) | `runtime/wind-runtime/src/composition/integrations.rs:668-685` |
| Register adapter theo kiến trúc đã chốt | `runtime/wind-runtime/src/composition/integrations.rs:248-257` |
| Cho `ToolPipeline` nhận schema từ integration host, lọc qua `profile_for` | `infrastructure/adapters/wind-adapters/src/tools/pipeline/mod.rs:184-201` |
| Đổi `CaptureAdapter` khỏi `InMemorySegmentStore` cứng | `src/adapter.rs:78` |
| Tách `capture.stop` khỏi cùng một call (tránh treo 10 phút trên `LongRunning`) | `src/adapter.rs:305-315` |

**Gate:** một test ở `wind-runtime` chứng minh model nhìn thấy `capture.start`
trong `tool_schemas()`. Không có test đó thì P2 không được coi là xong.

### P3 — Backend quay thật (việc lớn nhất)

**Điều kiện tiên quyết: P2 phải xong trước**, trừ chặn 2 (capability) có thể
song song.

| Việc | Ghi chú |
|---|---|
| Thêm `windows-capture` 2.0.1 | Bản 2.0 đã tích hợp sẵn hardware encoder + monotonic audio timing, tránh phải tự điều khiển D3D11 texture → NVENC. crates.io/crates/windows-capture |
| Thêm `wasapi` | Có `AudioClient::new_application_loopback_client(process_id, include_tree)` — tương đương "system loopback" mà `compatibility.md:11` ghi là `CONTRACT` |
| Thay nguồn `lavfi` trong `encode_motion_clip` bằng input thật | `src/media/mod.rs:134-149` |
| Nối `FrameQueue` vào nguồn frame thật | Port đã có sẵn: `src/video/mod.rs`, `src/worker/` — viết **một implementation port**, không viết lại pipeline |
| Cảnh báo FFmpeg 8: `all_channel_counts` bị bỏ khỏi runtime options | Cả `-ac` lẫn `-ar` đều fail trên 8.x. Khi thay `sine` bằng WASAPI rất dễ chạm. `h264_nvenc` vẫn đúng tên; concat demuxer không có breaking change CLI |

Giữ FFmpeg ở vai trò **muxer/remuxer + oracle** — phần này code đã làm đúng và
đã test.

**Gate bắt buộc — không có cái này thì P3 chưa xong:** một system gate thật sự
trên Windows 11, chạy `ffprobe` xác nhận `source` là input thiết bị chứ không
phải `lavfi`, và `ffmpeg -f null -` giải mã được. Chuyển `compatibility.md`
các dòng WGC/WASAPI/hardware encoder từ `CONTRACT` sang `SUPPORTED` — nhưng
**chỉ sau khi có lần chạy thật**, đúng nguyên tắc ở `compatibility.md:3-5`.

### P4 — Dọn và siết

| Việc | File:line |
|---|---|
| `pub mod fixture` → `#[cfg(test)]` hoặc `#[doc(hidden)]` | `src/lib.rs:19` |
| `simulate_crash_tail` → `#[cfg(test)]` | `src/native/mod.rs:111` |
| Xoá allow `result_large_err` thừa | `src/lib.rs:11` |
| Xoá `is_at_least` tautology (0 caller, 0 test) | `src/profile.rs:96-97` |
| `EncoderProbe` có trần fps để `select_encoder` lọc đúng | `src/encoding/mod.rs:39-46`, `:113-120` |
| `FailureFast` sửa comment hoặc xoá biến chết | `src/video/mod.rs:40-41,103` |
| Bật `AcceptanceThresholds::evaluate` trong `stop`/`finalize` — **chỉ sau P2-drift** | `src/profile.rs:166-198` |
| Siết ngưỡng đang nới tới 100% drop / 1s drift | `tests/system/recording/gates.rs:269-273` |
| Dựng `WindCaptureView` thật từ host state + thêm tab renderer | `apps/desktop/src/features/recording/mod.rs:163-187`, `apps/desktop-app/src/App.tsx:27,53-59` |
| Sửa `inventory.py` resolve snake_case → CamelCase | `docs/audit/inventory.py:293-295` |

## 4. Nợ tài liệu (làm sớm, tốn nửa giờ)

Các claim này sai **ngay bây giờ**, và sai ở đúng chỗ khó nhận ra nhất:

| File:line | Sửa thành |
|---|---|
| `features/ARCHITECTURE.md:102-103` | Bỏ "capture chạy ở tiến trình riêng", hoặc ghi rõ là chưa có |
| `features/ARCHITECTURE.md:107` | "FFmpeg khoá major 8" → chỉ có trong test, production không probe |
| `features/README.md:47` | "real H.264/MP4" → codec thật, **nguồn hình là mẫu thử** |
| `features/CAPABILITY.toml:32` | `capture_session` → `recording_state` (máy trạng thái thật là `RecordingState`) |
| `features/ARCHITECTURE.md:48` | Trỏ `README.md` compatibility matrix → trỏ `compatibility.md` |

`features/recording/wind-capture/compatibility.md` **không cần sửa** — nó đã
thành thật hơn cả mã nguồn nó mô tả. Đừng đụng vào.

## 5. Điều KHÔNG nên làm trong đợt này

- **Không viết lại `worker/` hay `segments/`.** Chúng là phần vững nhất của
  capability. Sửa P0/P1 ở trên là đủ; viết lại là mất 11 điểm mạnh đã ghi ở
  mục 7 của báo cáo.
- **Không thêm `Vec` không giới hạn.** `AvSyncMonitor.samples`,
  `IdempotencyLedger.receipts`, `NativeRecorder.records` đều chưa có trần.
  Trước khi thêm caller cho bất kỳ cái nào, thêm trần trước.
- **Không nối UI trước khi P2 xong.** Một panel recording mà không có backend là
  UI nói dối — tệ hơn không có panel.
- **Không quảng bá `SUPPORTED` khi chưa có lần chạy thật.** Đây là quy tắc của
  `compatibility.md:3-5` và là thứ giữ cho file đó đáng tin.

## 6. Định nghĩa "xong"

Không phải "test xanh". Test đã xanh từ trước khi bắt đầu.

Một phase chỉ xong khi:

1. `cargo test -p wind-capture --locked -- --test-threads=1` xanh
2. `cargo test -p wind-runtime --features system-gates --test recording_gates --test wp06_recording --locked -- --test-threads=1` xanh
3. `cargo clippy -p wind-capture --locked --all-targets` 0 error, 0 warning
4. `python scripts/generate-capability-catalog.py --check` xanh
5. Có **một** test mới mà **đỏ** nếu bản vá bị gỡ lại
6. Số dòng sổ rủi ro `crit`/`high` trong
   [`docs/audit/2026-09-28/01-recording.html`](docs/audit/2026-09-28/01-recording.html)
   đã giảm, và số đó được đo lại chứ không ước

Điểm 5 là điểm quan trọng nhất. Lần audit này tìm ra 11 `crit` — và **không cái
nào trong số đó có test nào đỏ**. Chúng đều là hành vi sai đang được bảo vệ bởi
tính đồng thuận, không phải bởi một assertion.
