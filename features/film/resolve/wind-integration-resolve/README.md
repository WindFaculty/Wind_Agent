# wind-integration-resolve

DaVinci Resolve cho pipeline FILM. Crate này **không** giả định sẽ nối được
với Resolve — và đó là điểm khác biệt so với `wind-integration-unreal`.

## Ba làn

| Làn | Free 21.0.4.5 | Studio | Cần gì |
|---|---|---|---|
| **external** (socket) | ❌ | ✅ | Studio licence |
| **in-app** (script tự chạy) | ✅ | ✅ | **một cú click menu** |
| **handoff** (file EDL) | ✅ | ✅ | không gì |

**Đừng nâng lên 21.1.** 21.1 gỡ Python khỏi bản free
(`Workspace ▸ Scripts` bỏ qua `.py` hoàn toàn, không cảnh báo) trong khi
external vẫn là Studio-only. Nâng lên = xoá đúng làn đang chạy được.

## Bảng lệnh

71 op, gọi qua JSON trên loopback. **`list_ops` trả về đúng danh sách** — không
phải đoán, không phải đọc file `.py`.

| Nhóm | Op |
|---|---|
| meta | `ping` `version` **`list_ops`** `constants` `set_page` |
| project | `project` `set_frame_rate` `set_setting` |
| media pool | `import` `newbin` `bin_delete` `pool_use_bin` `pool_bins` `pool_clips` `clip_get` `clip_set` `clip_set_metadata` `clip_color` `clip_delete` `clip_move` `clip_mark_in_out` |
| timeline | `timeline_list` `timeline_use` `create_timeline` `timeline_from_clips` `timeline_info` `timeline_set` `timeline_rename` `timeline_duplicate` `timeline_delete` `timeline_export` **`timeline_import`** `timeline_detect_cuts` `mark_in_out` `timecode` |
| tracks | `track_list` `track_add` `track_delete` `track_set` |
| items | **`append`** `items` `item_get` `item_set` `item_set_many` `item_rename` `item_delete` `item_color` `item_link` `item_fusion` |
| màu | `color_graph` `color_node` `color_lut` `color_cdl` `color_reset` `color_groups` |
| marker | `add_marker` `marker_list` `marker_delete` `item_marker_list` |
| render | `render_formats` `render_set_format` `render_settings` `render_presets` **`render_quick`** `render_start` `render_jobs` `render_status` `render_stop` `render_delete` `still_export` |
| probe | `capabilities` `quit` |

Ba op in đậm là **xương sống**: `append` dựng timeline, `list_ops` để agent biết
mình có gì, `timeline_import` để đưa một cú cắt vào.

## Dùng

```text
# 1. cài script vào Fusion\Scripts\Comp\ (in-app lane)
cargo run -p wind-integration-resolve --bin wind-resolve-bridge -- --arm-seconds 2

# 2. NGƯỜI DÙNG bấm: Workspace > Scripts > Comp > wind_resolve_bridge
#    Resolve phải restart trước đó nếu script vừa được cài

# 3. dò capability matrix của bản cài này
cargo run -p wind-integration-resolve --bin wind-resolve-bridge -- \
  --no-install --arm-seconds 30 --media <clip.mov> --export-dir <dir>

# 4. kiểm chứng handoff hai chiều: đọc timeline ra, ghi EDL, nạp lại, so sánh
cargo run -p wind-integration-resolve --bin wind-resolve-bridge -- \
  --no-install --arm-seconds 30 --round-trip <dir>\round.edl
```

## Kết quả đo trên free 21.0.4.5

**Chạy được — 15 read + 18 write**: version/page, project name + frame rate +
resolution, liệt kê timeline, cây bin, import media (thao tác lô), tạo timeline
(rỗng và từ clips), **`append` với source in/out + trackIndex + recordFrame**,
marker đủ 6 tham số, thêm/xoá/đổi tên/lock track, liệt kê item, xoá item
(kể cả ripple), export DRT/OTIO/EDL/AAF, **`RenderWithQuickExport`**, nạp
**EDL và DRT**.

⇒ Handoff **hai chiều**, và đã kiểm chứng bằng round-trip thật:
2 clip / 85 khung vào, 2 clip / 85 khung ra.

**Bị gate** — bốn dạng khác nhau, tuyệt đối không gộp:

| Dạng | Ví dụ |
|---|---|
| member là `None` ⇒ `TypeError` | `UIManager`, `GetGallery`, `GetTimelineList`, `SetCurrentPage`, `Timeline.SetCDL/SetLUT`, `GetNumberOfStreams` |
| trả falsy | `SetRenderSettings` (luôn `False`), `SetCDL`, `AddFusionComp`, `SetColorScience` |
| trả `null` | **`TimelineItem.GetProperty()` cho MỌI key** ⇒ transform/crop/opacity không dùng được |
| modal dialog | tạo timeline trùng tên ⇒ **treo cả bridge lẫn UI** |

Xem `compatibility.md` để có số đo đầy đủ, kèm bốn phát hiện làm đổi thiết kế.

## Ba điều tài liệu Blackmagic không nói

1. **`GetTimelineByIndex` cứu việc liệt kê timeline.** `GetTimelineList` là `None`
   trên free; `GetTimelineByIndex(idx)` thì chạy. Không có nó thì agent tạo timeline
   xong không quay lại được.
2. **Render chỉ đi được qua `RenderWithQuickExport`.** `SetRenderSettings` trả `False`
   với mọi dict hợp lệ ⇒ `AddRenderJob` không bao giờ tới được.
3. **Chỉ EDL và DRT nạp được.** OTIO/AAF/FCPXML/CSV/ALE đều *export* được nhưng
   Resolve **từ chối nạp lại**. Vì vậy EDL là định dạng handoff, không phải OTIO.

Và: `Export` trả `True` **không đáng tin** — `EXPORT_FCPXML_1_10` trả `True` và để lại
file 0 byte. Bridge đo lại kích thước file sau mỗi lần export.

## Vì sao external bị từ chối (đã xác nhận qua Preferences UI)

Kênh là **TCP socket** — `ScriptApp(GetAppName(), '127.0.0.1', ...)`,
`RemoteApp::Connect`. Listener do preference `System.Scripting.Mode` bật.

**Bản free không có control "External scripting using"** nên không ghi được
preference ⇒ không có listener ⇒ từ chối mọi kết nối từ tiến trình ngoài.

Đã kiểm trên chính máy này:

| # | Phép đo | Kết quả |
|---|---|---|
| 1 | Quét listener 60s | chỉ `0.0.0.0:49152`, cố định, không có cổng thứ hai |
| 2 | Nói chuyện 49152 | nhận TCP rồi im lặng ⇒ cổng UI |
| 3 | `ResolveDebug.txt` | 0 dòng `scripting`/`ScriptApp` ⇒ server không bật |
| 4 | `Resolve.exe` | **có** `System.Scripting.Mode`, `externalScriptingUsingLabel` |
| 5 | `Preferences ▸ User` | **không có mục "General"**; tìm "script" chỉ ra Metadata/Description/Script Supervisor |
| 6 | `Preferences ▸ System ▸ General` | 10 mục, **không có** "External scripting using" |
| 7 | Mở Preferences xong, quét config | `System.Scripting.Mode` **vẫn vắng** |

⇒ Widget có trong binary nhưng hàng đó **không render** ở bản free.

**Đính chính**: lần dò trước kết luận "là preference, không phải edition". Sai —
#5–#7 bác bỏ. Preference bị gate theo edition, không phải ngược lại.

## IF YOU NEED TO CHANGE

| Việc | Path |
|---|---|
| Tìm bản cài, đọc version, dò external gate | `src/discovery.rs` |
| Cài script in-app, đọc handshake, client, capability matrix | `src/inapp.rs` |
| **Nội dung script chạy trong Resolve** | `src/bridge/wind_resolve_bridge.py` |
| CLI cài + dò matrix + `--round-trip` | `src/bin/wind-resolve-bridge.rs` |
| **Ghi OTIO và EDL (lành trim)** | `src/interchange.rs` |
| Lỗi typed + cờ "còn đường fallback" | `src/error.rs` |
| Tool contract + handshake | `src/tool.rs` |
| Toàn bộ số đo | `compatibility.md` |

## Invariants

- **script phải nằm trong subfolder** (`Scripts\Comp\`). Ở gốc `Scripts\` nó bị
  bỏ qua âm thầm và menu hiện `No Scripts` — trông y hệt "free chặn Python";
- Resolve dựng **menu** script lúc khởi động ⇒ file mới cần restart. Nhưng **nội
  dung** file đọc lại mỗi lần bấm menu ⇒ sửa `.py` chỉ cần `cargo build` + cài lại;
- script bị **arm bằng một cú click của người** (`Workspace ▸ Scripts`), rồi phục
  vụ lệnh tới khi app đóng. Không có đường nào bỏ được cú click, kể cả trên Studio;
- **không op nào được phép bật modal dialog.** Bridge chạy trên main scripting
  thread nên dialog đóng băng cả bridge lẫn UI, và cổng vẫn mở ⇒ client không
  timeout thoát được. `create_timeline`/`timeline_from_clips` kiểm tra trùng tên
  trước khi gọi;
- client phải **mở kết nối mới cho mỗi lệnh** — script đóng socket sau mỗi reply;
- **bốn dạng gate phải tách**: *member là `None`*, *trả falsy*, *trả `null`*, và
  *modal dialog*. Gộp chung sẽ kết luận sai. Thêm dạng thứ năm
  `{"present": false, "type": "NoTimeline"}` cho "chưa có gì để dò";
- `Export` trả `True` **không phải bằng chứng** — phải đo kích thước file;
- op trả `{"ok": …}` phải tin `ok`, không tin truthiness của dict;
- handle của Resolve là **proxy dựng lại mỗi lần gọi** ⇒ so sánh timeline bằng
  **tên**, không dùng `==`;
- `SetCurrentTimeline` / `SetCurrentFolder` trả `False` khi đã đúng trạng thái ⇒
  phải đọc ngược trạng thái thật;
- **đừng suy duration từ `GetSourceEndFrame`** (không nhất quán) — dùng `GetDuration()`;
- `AddSubFolder` **không khử trùng tên** ⇒ `newbin` phải tái dùng bin đã có;
- **Resolve không có API ghi extent và không có API transition** ⇒ trim và
  transition đi qua làn interchange. Định dạng duy nhất vừa tác giả được vừa nạp
  được là **EDL**; reel lấy từ stem file, giữ `_` và `-`;
- **probe ghi thật vào project, và nhiều lần trong một phiên sẽ kẹt project** (mọi
  lệnh ghi media-pool trả rỗng) ⇒ chạy lại phải kèm restart Resolve;
- `BRIDGE_SCRIPT` dùng `include_str!` ⇒ nội dung `.py` **đóng băng lúc build**;
- external probe ba chiều (`Connected` / `Refused` / `NoMarker`), không phải bool.
  `fuscript` **exit 0** ngay cả khi không tìm thấy script;
- `fuscript -q` nhận **đường dẫn file**, không nhận chuỗi script;
- phải xác nhận `Resolve.exe` đang chạy **trước** khi kết luận licence.

## Chạy

```text
cargo test -p wind-integration-resolve --locked -- --test-threads=1
cargo test -p wind-integration-resolve --locked -- --nocapture   # xem transcript
```

Xem `compatibility.md` và skill `agent/skills/builtin/resolve-inapp-bridge/`.
