# wind-capture compatibility

Ma trận này trung thực về những gì đã đo. `SUPPORTED` chỉ dùng khi có một lần chạy
thật trên phần cứng/OS; hành vi chỉ chứng minh bằng fixture là `CONTRACT` và không
được quảng bá là hỗ trợ phần cứng. `NOT_RUN` = chưa xác minh.

| Area | Backend | State | Evidence |
|---|---|---|---|
| WGC monitor frames | Windows Graphics Capture (`windows-capture` 2.0.1) | SUPPORTED | `src/wgc/source.rs`; đo 2026-09-28 trên laptop NVIDIA RTX 5060 + Intel UHD, `\\.\DISPLAY1`: 2560x1600 RGBA, 30/1 fps, 1.5 s, `h264_nvenc`, `ffprobe` xác nhận `h264`/`yuv420p`/`nb_frames=45`, `ffmpeg -f null -` exit 0 |
| WGC window frames | Windows Graphics Capture | NOT_RUN | `src/wgc/target.rs` + `src/wgc/source.rs` có đường `Window::from_raw_hwnd`; chưa chạy thật trên cửa sổ cụ thể |
| WGC region frames | crop của item (`Frame::buffer_crop`) — WGC **không** có primitive region | SUPPORTED (giới hạn nêu dưới) | `src/wgc/frame.rs` (`RegionRect::crop_within`); đo 2026-09-28: rect (64,64) 320x240 trên monitor 2560x1600 → output đúng 320x240, decode sạch |
| GPU frames → encoder | hardware encoder | CONTRACT | `src/encoding/` (probe/selection) |
| Microphone / system loopback | WASAPI (`wasapi` 0.24.0) | SUPPORTED | `src/wgc/audio.rs`; đo 2026-09-28: mic `"Microphone Array (Realtek(R) Audio)"` 48 480 mẫu / 1 010 ms / 48 kHz / 2 kênh; loopback `"Speakers (Realtek(R) Audio)"` 48 480 mẫu, cùng tỉ lệ |
| Ràng buộc thứ tự WGC ↔ WASAPI trong một process | `windows-capture` 2.0.1 + `wasapi` 0.24.0 | **FAULT, đã tái lập; hiện không còn tái hiện** | `WGC → WASAPI → WGC` từng gây `STATUS_ACCESS_VIOLATION` giết process (Windows Application log: 43 sự kiện `0xc0000005` ngày 2026-09-28, 17:32–17:55). 14 cấu hình chạy sau đó — kể cả đúng plan đó — đều sạch. **Đây là "đã ngừng tái lập", không phải "không bao giờ xảy ra"**: một máy, một phiên, và không xác định được nguyên nhân thay đổi. Vì vậy guard `WgcError::CaptureSessionOrder` được **giữ nguyên, không nới** (`src/wgc/mod.rs`) — thay đổi nó cần bằng chứng mạnh hơn 14 lần sạch trên một máy |
| Segment nhiều lần trong một process, xen kẽ audio↔video | — | **BLOCKED (có chủ đích)** | bị `CaptureSessionOrder` chặn; cần một screen session sống suốt recording rồi cắt segment từ pipe của nó, hoặc tách audio sang process khác |
| Segment nhiều lần, tuần tự (audio rồi video mỗi segment) | `SegmentSource::Real` qua `src/worker/recording.rs` | **CHƯA CHẠY THẬT** | `wgc::run` tự capture audio trước video nên không tạo ra plan `WGC→WASAPI→WGC`; chưa có lần chạy thật với 2+ segment trên cùng process nên chưa quảng bá |
| Nguồn hình đứng yên / cửa sổ bị minimize | WGC là change-driven | CONTRACT (đo 2026-09-28) | `StalePolicy` (`src/wgc/cadence.rs`): 2 s không có frame mới → `stale_at_ms`; tỉ lệ lặp ≥ 950‰ → `degraded`. **Cả hai là sự thật ghi ra, không phải lỗi** — `encode_from_frames` xoá file dở khi `Err`, nên ném lỗi sẽ huỷ cả video thật đã quay. Lưu ý: màn hình đứng yên và cửa sổ minimize **không phân biệt được** từ phía consumer, nên đây là trần trung thực chứ không phải phân định |
| Encode/remux thật qua đường input thật | `FFmpegTool::encode_from_frames` + `PipeDrain` | SUPPORTED | `src/media/real.rs`; `the_drain_reads_a_child_that_writes_past_the_64_kib_pipe_buffer` |
| Chọn encoder h264 | `h264_encoder()` — probe chức năng 1 frame 64×64 cho `h264_nvenc`, software không probe | CONTRACT | `src/media/mod.rs`; danh sách rỗng → `Err` thay vì đoán; downgrade luôn kèm `reason` |
| Segment container (fMP4) | fixture muxer | CONTRACT | `src/segments/container.rs` |
| Segment thật (MP4 do FFmpeg sinh) | publish nguyên văn, không bọc `WSEG` | SUPPORTED | `SegmentLedger::finalize_container`; `container::validate` đối chiếu container khai trong manifest với byte thật — lệch là lỗi |
| Mã hoá H.264 + mux MP4 thật qua FFmpeg | `FFmpegTool` (`WIND_FFMPEG`/`WIND_FFPROBE` hoặc `PATH`, `h264_nvenc` → fallback `libx264`) | CONTRACT | `src/media/mod.rs` |
| Lần chạy encode/remux 1080p60 thật | FFmpeg 8.1.2 (gyan.dev full build) trên máy tham chiếu | SUPPORTED (encode) | `src/media/real.rs`: `encode_from_frames` và `concat_copy` đã chạy; probe trả `h264` + `duration 1.500000` |
| Đường input thật (RGBA qua stdin + WAV) | `FFmpegTool::encode_from_frames` + `PipeDrain` | SUPPORTED | `src/media/real.rs`; `a_piped_encode_produces_a_decodable_mp4_from_the_rawvideo_input` + `the_drain_reads_a_child_that_writes_past_the_64_kib_pipe_buffer` |
| External decode oracle | `ffprobe` + `ffmpeg -f null -` | SUPPORTED | `src/media/real.rs`; đã chạy trên file capture thật, exit 0 |
| Persistent segment store (`.part` + atomic rename + sha256) | real filesystem | SUPPORTED | `src/segments/disk.rs` |
| Segment ledger + crash recovery | in-memory store | CONTRACT | `src/segments/recovery.rs` |
| Thu hồi segment đã publish | `retention::reclaim_published` | CONTRACT | `src/retention.rs` + `SegmentStore::remove_published`; `DiskSegmentStore` đã có impl. Ba chặn cứng: không có record → từ chối; recovery coi là tail → từ chối; còn reference/TTL → giữ. Xoá record **trước** rồi mới xoá byte, để crash giữa hai bước còn lại orphan (được báo, không xoá) chứ không để lại record nói về media không tồn tại |
| Free-space probe thật cho disk reserve | `DiskSegmentStore::with_free_space_probe` | CONTRACT | `src/segments/disk.rs`; **chưa ai wire** — xem dưới. Không có probe thì `available_bytes()` trả `None` và `admit` cho qua, **không** giả vờ `u64::MAX`; sàn 64 MiB vẫn còn |
| Native crash tail isolation | real filesystem | CONTRACT | `src/native/` (AC14) |
| Đo mất frame khi crash (measured loss) | hardware run | NOT_RUN | chưa xác minh |
| Export từ segment đã finalize | `concat_copy` (concat demuxer, `-c copy`) | CONTRACT | `src/media/mod.rs` |
| Segment nhiều lần trong một process (audio + video xen kẽ) | — | **BLOCKED** | bị `CaptureSessionOrder` chặn; cần một screen session sống suốt recording rồi cắt segment từ pipe của nó, hoặc tách audio sang process khác |
| Rescale về profile (capture 1440p + profile 1080p60) | — | **CHƯA LÀM** | `src/media/real.rs` không thêm `-vf scale`; `PipedEncode::matches_profile` trả `false` thay vì quảng bá khớp |
| OS/GPU/driver matrix, real WGC/WASAPI soak | target hardware | NOT_RUN | chỉ 1 máy, 1 phiên, ~1 s mỗi probe; chưa soak |

Profiles (`src/profile.rs`): `efficient` (1280x720@30), `balanced` (1920x1080@30),
`quality` (2560x1440@60). Một profile chỉ được quảng bá sau một lần soak đo được
trên thiết bị mục tiêu; cả ba hiện vẫn là `CONTRACT`.

## Ghi chú về region

WGC không có primitive region: nó chỉ cấp *item* nguyên vẹn (một monitor qua
`CreateForMonitor`, một cửa sổ qua `CreateForWindow`). Region ở đây là **crop của
item đã capture** (`Frame::buffer_crop`), và toạ độ là theo chính item đó, không
phải theo virtual desktop — vì `windows-capture` 2.0.1 chỉ expose
`Window::rect()` (cửa sổ), không có rect cho monitor, và
`tests/architecture/forbidden_imports.rs` dành riêng `windows_sys::` cho
`wind-platform` nên crate này không tự gọi `GetMonitorInfoW` để bịt lỗ hổng đó.
Một rect toạ độ-desktop bám vào monitor là **khoảng trống đã báo**, không phải
một cách diễn giải âm thầm: rect trượt ra ngoài item là `WgcError::RegionOutOfBounds`.

## Ghi chú về đường ghi

`CaptureWorker` có hai đường lấy byte cho một segment, chọn bằng
`SegmentSource` (`src/worker/recording.rs`):

| Arm | Segment chứa | Dùng khi nào |
|---|---|---|
| `Synthetic` | header `WSEG` + 16 byte metadata mỗi frame (sequence + timestamp) | CI, `tests/system/recording/gates.rs`, mọi máy không có màn hình. **Đây không phải video** và record của nó ghi rõ điều đó vào `finalize_reason` |
| `Real` | MP4 thật do `wgc::run` sinh, publish nguyên văn | sản phẩm |

Trước 2026-09-28 chỉ có arm `Synthetic` trên đường control plane, nên một lệnh
`capture.start` sinh ra file toàn số thứ tự và timestamp. `wgc/` tồn tại nhưng
**không có caller nào ngoài test của chính nó**; số `compatibility.md` quảng bá
`SUPPORTED` cho WGC mà không có đường nào tới nó. Arm `Real` là mắt xích nối
hai thứ đó.

## Ghi chú về free-space probe

`wind-capture` không được phép phụ thuộc `wind-platform`
(`apps/cli/src/deps.rs:444-449` liệt kê `allowed_internal`, và
`tests/architecture/forbidden_imports.rs:63-66` dành riêng `windows_sys::` cho
`wind-platform`). Vì vậy store nhận một `FreeSpaceProbe` do caller cấu, và
`wind-runtime` — nơi **được** phép phụ thuộc `wind-platform` — phải truyền
`OsSpaceProbe` vào. Chỗ cắm: `runtime/wind-runtime/src/course/pipeline.rs:363`.
Chưa làm: đến lúc đó `low_disk` vẫn không chặn được ghi trên đường thật.
