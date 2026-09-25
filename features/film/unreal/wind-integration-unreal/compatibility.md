# wind-integration-unreal compatibility

`CONTRACT` means the behaviour is proven against the deterministic fixture; a
real editor/GPU run is still required before advertising it.

| Operation | Bridge | State | Evidence |
|---|---|---|---|
| `unreal.inspect_world` | Remote Control (>= 4.27) | CONTRACT | `src/version.rs`, `src/fixture.rs` |
| `unreal.list_assets` | Editor Scripting (>= 4.26) | CONTRACT | `src/version.rs` |
| `unreal.set_property` | Editor Scripting (>= 4.26) | CONTRACT | `src/resource.rs` |
| `unreal.import_asset` | Editor Scripting (>= 4.26) | CONTRACT | `src/fixture.rs` |
| `unreal.validate` | Native Plugin (>= 5.0) | CONTRACT | `src/version.rs` |
| `unreal.capture_viewport` | Remote Control (>= 4.27) | CONTRACT | `src/fixture.rs` |
| Real Unreal editor + rendering RHI | target engine | NOT_RUN | chưa có bằng chứng chạy editor thật |

Bridge choice và `minimum_version` ở trên lấy từ `src/version.rs` (đã kiểm
bằng unit test). `5.3.2` chỉ là version của engine trong fixture/test, **không**
phải một install đã chạy; vì vậy dòng editor thật là `NOT_RUN`, không gắn version.

## WP11 cinematic/FILM pipeline

`CONTRACT` means the behaviour is proven against the deterministic fixture.
`ENGINE` (install thật được probe và khóa, hoặc một lần chạy FFmpeg thật) chưa
được chứng minh bằng bằng chứng nào trong repo này, nên không dùng nhãn đó.

| Capability | State | Evidence |
|---|---|---|
| Lock series 5.8.x + `Build.version` probe + discovery | CONTRACT | `src/discovery.rs` (`LOCKED_SERIES_MAJOR`/`MINOR` = 5/8, `mock_locked()` = 5.8.2) |
| Real 5.8.2 install được probe trên máy tham chiếu | NOT_RUN | chưa xác minh |
| Headless `UnrealEditor-Cmd.exe` command + fallback runner | CONTRACT | `src/discovery.rs`, `src/render.rs` |
| Blender WP10 / Meshy WP09 manifest ingest + integrity | CONTRACT | `src/ingest.rs` |
| Pinned, immutable `LevelSequenceRevision` | CONTRACT | `src/sequence.rs` |
| AC21 missing-frame render resume (zero asset recreation) | CONTRACT | `src/render.rs` |
| Per-shot dirty rebuild + FFmpeg concat master + `ffmpeg -f null -` decode oracle | CONTRACT | `src/timeline.rs` (FFmpeg resolved qua `WIND_FFMPEG`/`WIND_FFPROBE` hoặc `PATH`) |
| Một lần chạy FFmpeg thật cho master + decode oracle | NOT_RUN | chưa xác minh trên máy tham chiếu |

Runtime limits are recorded per operation in `BridgeDecision.runtime_limit`
(e.g. editor-only APIs do not run in a packaged game; viewport capture needs a
rendering RHI). `-nullrhi` trên máy không GPU sẽ tắt một số screen-space/post-process
effect; preset dùng cho pilot phải được ghi lại thay vì đổi âm thầm.
