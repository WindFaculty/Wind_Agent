# Resolve compatibility

Mọi thứ dưới đây là **đo trên máy này**, không trích từ tài liệu. Nguồn ground truth
cho chữ ký là `C:\ProgramData\Blackmagic Design\DaVinci Resolve\Support\Developer\Scripting\README.txt`
(1150 dòng, `Last Updated: 24 Jul 2026`). Ngày đo: **2026-09-28/29**.

## Máy đã kiểm

| Mục | Giá trị |
|---|---|
| Sản phẩm | `DaVinci Resolve` (**không phải** `... Studio`) |
| Phiên bản | `21.0.4.5` (`Resolve.exe` ProductVersion; prefs `Resolve.Version=21.0.4`) |
| `fuscript.exe` / `fusionscript.dll` | có / có |
| Marker "Studio" trong `%APPDATA%\...` | không có |
| Media test | `probe_a.mp4` 1920x1080 24fps 144 khung + AAC (sinh bằng ffmpeg 8.1.2) |

## Bốn dạng gate — không được gộp

`OpResult` phân loại theo đúng bốn dạng này. Trộn chúng là lỗi đã mắc phải ở đây:

| Dạng | Dấu hiệu | Ví dụ đo được |
|---|---|---|
| **member vắng** | `getattr` trả `None`, gọi vào ⇒ `TypeError` | `Timeline.SetCDL`, `Timeline.SetLUT`, `resolve.SetCurrentPage`, `MediaPoolItem.GetNumberOfStreams` |
| **trả falsy** | gọi bình thường, kết quả rỗng | `Project.SetRenderSettings` (luôn `False`), `SetCurrentRenderFormatAndCodec`, `ExportCurrentFrameAsStill`, `TimelineItem.SetCDL` |
| **trả `null`** | thành viên có, giá trị không | `TimelineItem.GetProperty()` ⇒ `null` cho **mọi** key |
| **modal dialog** | treo cả thread, không có giá trị trả về | `CreateTimelineFromClips` / `CreateEmptyTimeline` với tên trùng |

Dạng thứ tư nguy hiểm nhất: bridge chạy trên **main scripting thread** của Resolve, nên
một dialog modal **đóng băng cả bridge lẫn UI** cho tới khi người dùng bấm. Không timeout
nào cứu được: cổng vẫn mở và mọi lệnh sau xếp hàng phía sau. Vì vậy `create_timeline` và
`timeline_from_clips` kiểm tra trùng tên **trước khi gọi**, và `replace` là tên tuỳ chọn.

Ngoài ra bản free còn bật **dialog paywall** ("You have reached a limitation with DaVinci
Resolve") khi chạm chức năng Studio. Cùng hậu quả: treo.

## Bảng gate

| Đường | Free 21.0.4.5 | Studio |
|---|---|---|
| `fuscript -q` → `Resolve()` | `WIND_RESOLVE=0` | marker kết nối |
| Python ≥3.6 `scriptapp("Resolve")` | `None` | object |
| Import/export file (OTIO/EDL/FCPXML/AAF/DRT) | OK | OK |

## Hành vi `fuscript` đã quan sát

| Đầu vào | stdout | stderr | exit |
|---|---|---|---|
| `-q <đường dẫn .lua tồn tại>` | output của script | — | 0 |
| `-q "<nội dung script>"` | rỗng | `FusionScript: local r  not found` | **0** |
| `-q <file không tồn tại>` | rỗng | `FusionScript: ... not found` | **0** |

Exit code luôn 0. Đây là lý do crate dùng probe ba chiều: nếu chỉ kiểm "có marker hay
không", một script chưa từng chạy sẽ bị báo thành licence gate.

## Vì sao external bị từ chối

Kênh là **TCP socket** (`ScriptApp(GetAppName(), '127.0.0.1', ...)`, `RemoteApp::Connect`),
listener do preference `System.Scripting.Mode` bật. **Bản free không có control "External
scripting using"** ở cả trang System lẫn User ⇒ không có preference ⇒ không có listener.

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

**Đính chính**: lần dò trước kết luận "là preference, không phải edition". Sai — #5–#7
bác bỏ. Preference bị gate theo edition, không phải ngược lại.

## Làn 3: script in-app — chạy được trên free

Script đặt trong `%APPDATA%\Blackmagic Design\DaVinci Resolve\Support\Fusion\Scripts\<subfolder>\`
được Resolve liệt kê dưới `Workspace ▸ Scripts`. Chạy nó, Blackmagic tiêm một global
`resolve` **sống**.

### Cần đúng thư mục con

Script ở **gốc** `Scripts\` sẽ **không** xuất hiện — menu hiện `No Scripts`. Phải nằm trong
subfolder (`Comp`, `Edit`, `Color`, `Deliver`, `Utility`, `Tool`). Danh sách được dựng
**lúc khởi động** ⇒ script mới cần restart Resolve.

**Đính chính quan trọng**: *nội dung* file được đọc lại **mỗi lần bấm menu**, không phải
lúc khởi động. Đo được: sửa `.py`, `cargo build`, cài lại, bấm menu ⇒ chạy bản mới, **không
cần restart**. Chỉ *thêm file mới* mới cần restart.

### Nhận được gì (đo)

| Năng lực | Kết quả |
|---|---|
| Global `resolve` | `<BlackmagicFusion.PyRemoteObject>` — sống, dùng được |
| `GetVersionString()` / `GetProductName()` | `'21.0.4.5'` / `'DaVinci Resolve'` |
| `import socket` + bind/listen/accept | OK — `127.0.0.1:60685` |
| `subprocess.run`, `ctypes`, ghi file | OK |
| `import DaVinciResolveScript` | **FAIL** — `ModuleNotFoundError` |

## Capability matrix — đo trên free 21.0.4.5

Chạy bằng `wind-resolve-bridge --media <clip> --export-dir <dir>`. Kết quả này là **đo**.

### Chạy được — read (15)

`resolve.version`, `resolve.product_name`, `resolve.current_page`, `project.name`,
`project.frame_rate`, `project.timeline_count`, `timeline.list`, `resolve.fusion`,
`mediapool.root_folder`, `mediapool.bins`, `resolve.get_media_storage`,
`project.get_timeline_by_index`, `project.render_with_quick_export`

### Chạy được — write (18)

`project.set_frame_rate`, `mediapool.add_subfolder`, `mediapool.import_media`,
`mediapool.create_empty_timeline`, `mediapool.create_timeline_from_clips`,
`timeline.append`, `timeline.add_marker`, `timeline.set_current`, `track.add_video`,
`track.add_audio`, `timeline.export_drt`, `timeline.export_otio`, `timeline.export_edl`,
`timeline.export_aaf`, `timeline.item_node_graph`, `project.render_formats`,
`project.render_quick_export`

### Bị gate

| Nhóm | Op | Hình dạng |
|---|---|---|
| member vắng | `resolve.ui_manager` | `NoneType` ⇒ **Studio only** |
| member vắng | `resolve.get_gallery` | `NoneType` ⇒ Gallery không dùng được |
| member vắng | `project.get_timeline_list` | `NoneType` ⇒ **chỉ có `GetCurrentTimeline()`** |
| member vắng | `timeline.set_cdl` | `TypeError: 'NoneType' object is not callable` |
| member vắng | `timeline.set_lut` | `TypeError` |
| member vắng | `resolve.set_page` | `SetCurrentPage` là `None` ⇒ `TypeError` |
| member vắng | `clip.stream_count` | `GetNumberOfStreams` là `None` |
| trả falsy | `project.set_color_science` | `SetSetting` trả `False` |
| trả falsy | `project.set_gpu_processing` | `SetSetting` trả `False` |
| trả falsy | `project.set_render_settings` | **luôn** `False`, mọi dict hợp lệ |
| trả falsy | `timeline.item_set_property` | `SetProperty` trả `False` |
| trả falsy | `timeline.item_cdl` | `TimelineItem.SetCDL` trả `False` |
| trả falsy | `timeline.item_fusion_comp` | `AddFusionComp()` ⇒ `None` |
| trả falsy | `timeline.detect_scene_cuts` | trả `False` (2 clip giống nhau — có thể đúng) |

Nếu probe chỉ kiểm "trả truthy không", cả bốn nhóm bị gộp làm một và ta kết luận sai. Đó là
lý do `OpResult` tách `works` / `gated` / `failed` riêng, vì sao nhóm *member presence* trả
`{present, type}`, và vì sao có thêm `{"present": false, "type": "NoTimeline"}` để phân
biệt "chưa có timeline để dò" với "bị edition giữ".

## Bốn phát hiện làm đổi thiết kế

### 1. `GetTimelineByIndex` cứu nguyên việc liệt kê timeline

`GetTimelineList` là `None` trên free, nên không có cách nào quay lại timeline đã tạo.
`GetTimelineByIndex(idx)` (`README.txt:164`, 1-based) thì chạy được. Đo được trên project
thật: 6 timeline liệt kê đủ tên, `start_frame`, `end_frame`, cờ `current`.

**Cạm bẫy**: handle của Resolve là proxy dựng lại mỗi lần gọi, nên `timeline == current`
**luôn cho `False`**. Phải so sánh **tên**.

### 2. Render chỉ đi được qua `RenderWithQuickExport`

`SetRenderSettings` trả `False` với **mọi** dict hợp lệ, kể cả `{TargetDir, CustomName,
SelectAllFrames: True}` mà tài liệu liệt kê. ⇒ `AddRenderJob` không bao giờ tới được.
Nhưng `Project.RenderWithQuickExport(preset, {TargetDir, CustomName})` chạy được và trả về
`{"JobStatus": "Render Complete", "CompletionPercentage": 100}` sau 1.5 s, sinh file 9.7 MB.
**Đây là làn render duy nhất.**

`GetQuickExportRenderPresets()` trả 9 preset; `GetRenderPresetList()` trả 24;
`GetRenderFormats()` trả 22 định dạng.

### 3. Export trả `True` nhưng có thể ghi 0 byte

Đo trên cùng project, cùng timeline:

| Định dạng | Kết quả |
|---|---|
| `EXPORT_DRT` | 23 848 B |
| `EXPORT_OTIO` | 62 610 B |
| `EXPORT_EDL` | 459 B |
| `EXPORT_AAF` + `EXPORT_AAF_NEW` | 303 104 B |
| `EXPORT_AAF` + `EXPORT_NONE` | **`False`** — AAF **bắt buộc** có subtype |
| `EXPORT_FCPXML_1_8` | 1 346 B |
| `EXPORT_FCPXML_1_10` | **0 byte, trả `True`** |
| `EXPORT_ALE` / `EXPORT_TEXT_CSV` | 732 B / 1 039 B |

⇒ `Timeline.Export` trả `True` **không phải bằng chứng**. Bridge đo lại kích thước file sau
mỗi lần export và báo `bytes`, coi 0 byte là thất bại. Đây là bài học đắt nhất của phiên
đo: một lời hứa không phải bằng chứng.

### 4. Chỉ EDL và DRT nạp được — OTIO/AAF/FCPXML bị từ chối

Nạp lại **chính file Resolve vừa export** qua `MediaPool.ImportTimelineFromFile`:

| Định dạng | Export | Import |
|---|---|---|
| **EDL** | ✓ | **✓ 86400→86688** |
| **DRT** | ✓ | **✓ 86400→86688** |
| OTIO (của Resolve) | ✓ | ✗ refused |
| OTIO (của agent) | ✓ | ✗ refused |
| AAF | ✓ | ✗ refused |
| FCPXML 1.8 | ✓ | ✗ refused |
| CSV / ALE | ✓ | ✗ refused |

⇒ `UNGATED_FORMATS` cũ `["otio","edl","fcpxml","aaf"]` **sai cho hướng import**. Đã đổi
thành `["edl"]`; `drt` nằm trong `IMPORTABLE_FORMATS` nhưng agent không tác giả được DRT.

Hai lý do khiến OTIO của Resolve không nạp được: nó là document trần `Timeline.1` với
`timelines: []`, khác hẳn bundle `OpenTimelineIO.1` mà `interchange.rs` phát ra. **Hai
chiều không thể dùng chung một parser.**

## Làn trim — đã kiểm chứng

Resolve **không có API ghi extent**: `GetLeftOffset`/`GetRightOffset` chỉ đọc
(`README.txt:477-478`), và **không hề có** `AddTransition` nào trong API. Nên một cú cắt
được diễn đạt bằng **tài liệu interchange rồi nạp vào**.

Bộ ghi `HandoffTimeline::to_edl()` (CMX3600) là con đường đó, và nó đã được kiểm chứng:

```text
wrote   final.edl (421 bytes, 2 clips, sha256 2254e0cc2df5a90f)
before  2 clips / 85 frames
after   2 clips / 85 frames
ROUND TRIP OK: the interchange document reproduces the timeline
```

EDL viết tay cũng nạp được, và cho thấy trim là thật:

```text
001  PROBE_A V  C  00:00:00:12 00:00:02:00 01:00:00:00 01:00:01:13
-> item source_start 12, source_end 49, left_offset 12, right_offset 95
```

`left_offset`/`right_offset` là số frame còn trình chỉnh được mỗi bên — bằng chứng Resolve
thực sự đã cắt, không phải chỉ ghi một con số vào file.

**Reel** phải lấy từ **stem của file media**, giữ nguyên `_` và `-`: `probe_a.mp4` ⇒
`PROBE_A`. Bản đầu lọc còn alphanumeric thành `PROBEA` — vẫn import được, nhưng với media
offline chứ không phải clip thật.

**Cùng timeline ⇒ EDL giống hệt nhau byte-for-byte** (sha256 trùng giữa hai project khác
nhau). Handoff là idempotent.

## Vòng đời phiên — giới hạn vận hành quan trọng nhất

Sau nhiều lần ghi media-pool trong **cùng một phiên Resolve**, project rơi vào trạng thái:

| Vẫn chạy | Hỏng |
|---|---|
| mọi lệnh đọc | `AddSubFolder` ⇒ `None` |
| `Export` mọi định dạng | `SetCurrentFolder` ⇒ `False` |
| `RenderWithQuickExport` | `ImportMedia` ⇒ `[]` |
| | `CreateTimelineFromClips` ⇒ `None` |
| | `ImportTimelineFromFile` ⇒ `None` |

Đây **không** phải project hỏng: **restart Resolve là tất cả**. Mở lại đúng project đó và
cùng những lệnh đó chạy bình thường (`newbin` ⇒ `True`, `import` ⇒ 1 clip,
`ImportTimelineFromFile` ⇒ `86400→86485`).

⇒ **Probe không an toàn khi chạy lại nhiều lần trong một phiên.** Chạy lại phải kèm
restart Resolve. Đây là lý do capability probe ghi thật vào project và phải trỏ vào
project vứt đi.

## Cạm bẫy khác đã đo

- `AddSubFolder` **không khử trùng tên**. Gọi 9 lần với cùng tên ⇒ 9 bin, mọi tra cứu theo
  tên sau đó mơ hồ. `newbin` nay tái dùng bin đã có.
- `SetCurrentTimeline` trả `False` khi timeline **đã** là current, dù trạng thái đúng như
  mong muốn. `timeline_use` đọc ngược từ project thay vì tin giá trị trả về.
- `SetCurrentFolder` cũng vậy.
- `GetSourceEndFrame` **không nhất quán**: clip nguyên bản cho 0..143 với `duration` 144
  (inclusive), clip đã cắt cho 12..49 với `duration` 37 (exclusive). ⇒ **đừng suy
  duration từ `GetSourceEndFrame`; dùng `GetDuration()`.**
- `GetMarkerList` không tồn tại; tên đúng là `GetMarkers()`.
- `GetTrackProperty` không tồn tại; dùng `SetTrackName`/`SetTrackEnable`/`SetTrackLock`.
- `TimelineItem.SetProperty("Speed", …)` **không có trong bảng key** (`README.txt:916-1010`);
  chỉ có `RetimeProcess` và `MotionEstimation`, và cả hai cũng không đổi tốc độ thật.
- `resolve.SetCurrentPage` có trong tài liệu nhưng là `None` trên free.
- Bridge đóng socket sau mỗi reply ⇒ client phải mở kết nối mới cho mỗi lệnh.
- `BRIDGE_SCRIPT` dùng `include_str!` ⇒ **luôn `cargo build` trước khi cài lại**, nếu không
  installer ghi bản cũ và báo "unchanged".
- Đường dẫn dùng `os.path.join`, không nối tay bằng `/`.

## Cạm bẫy khi sửa bridge script

- `main()` dùng `with open(PORT_FILE, "w") as handle:` sẽ **che mất hàm `handle()`** ở
  scope module. Biến file phải đặt tên khác (`port_file`).
- Trong `handle()` bắt lỗi theo từng op, không để ngoại lệ giết cả reply.
- `resolve.GetProperty("Start Frame")` trả chuỗi/float tuỳ bản; phải ép kiểu, và
  `GetNumberOfStreams` thì không tồn tại.

## Chưa xác minh

- `scriptapp("resolve")` (chữ thường) — cả hai đều `None`, không phân biệt được alias hợp
  lệ với gate.
- `RESOLVE_SCRIPT_HOST` (chế độ network) — không có trong README chính thức.
- Hành vi trên bản **Studio** — toàn bộ bảng trên là free. Trên Studio `SetProperty`,
  `SetCDL`, `SetRenderSettings`, `AddFusionComp`, `ExportCurrentFrameAsStill` và
  `SetCurrentPage` được kỳ vọng chạy, nhưng **chưa đo**.
- Crate `resolved` (crates.io) — Windows + Studio only, chưa build.
- Chuyển đổi tốc độ (speed ramp) — không tìm thấy key nào trong bảng tài liệu; nghi vấn là
  **làm được theo cách khác** chứ không phải qua `SetProperty`.

## Ghi chú tài liệu

`README.txt` liệt kê `ImportTimelineFromFile` dưới **MediaPool**, không phải dưới
`resolve` (`README.txt:242`). Tài liệu cũng mô tả preference như một cơ chế bật/tắt được và
nói mặc định là cho phép gọi từ command line; trên bản free mặc định đó **không đúng** vì
UI không có control để bật.
