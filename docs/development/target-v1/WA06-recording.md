# WA06 — Recording độc lập và phục hồi theo segment

Trạng thái: **PLANNED**. Nguồn: kiến trúc đích §3, §8, §12, §19–20, §23.
Đọc trước: [quy ước](README.md), [WA05](WA05-integration-sdk.md). Tiếp theo: [WA07](WA07-engines-research.md).

## Mục tiêu và đầu vào

`wind-capture` capture/encode/mux độc lập với UI và LLM. Segment đã finalize sống qua crash; tail có thể mất nhưng phải báo đúng. Gate đầu vào: WA05 tool/gate/host, WA04 GPU/disk leases, Windows baseline. Không hứa zero-frame-loss hay hỗ trợ mọi GPU trước đo thật.

## File đích và owner

```text
integrations/capture/
  README.md, manifest.toml, compatibility.md
  src/control/              tool adapter và session commands
  src/worker/               wind-capture entrypoint/lifecycle
  src/video/                WGC và GPU pipeline
  src/audio/                microphone/system audio/timebase
  src/encoding/             encoder adapters/probe/fallback
  src/segments/             finalize/recovery/export
  tests/, fixtures/
apps/desktop/src/features/recording/
tests/system/recording/
```

Capture sở hữu recording session/segment state; workspace sở hữu artifact metadata/retention references; security sở hữu screen/mic grants. RPC chỉ control/metadata, media buffers không đi qua event JSON.

## WA06.P1 — Spike thiết bị và contract recording

**Đầu vào:** hardware matrix WA00, SDK và resource budgets.

1. `WA06.P1.T1`: spike Windows Graphics Capture, encoder probe và WASAPI trên máy đích; ghi OS/GPU/driver, supported targets, resolutions, audio routes, CPU/GPU load.
2. `WA06.P1.T2`: chốt frame/audio timebase, segmented container, finalize/recovery strategy bằng decode thử; lựa chọn codec/container/API được xác minh theo phiên bản triển khai.
3. `WA06.P1.T3`: contract start/pause/resume/stop/status/marker idempotent; session gồm target identity, pinned worker version, grant, segment IDs, monotonic timestamps, drops/drift và output manifest.
4. `WA06.P1.T4`: chốt quality profile, bounded buffers, disk reserve threshold, fallback policy và ngưỡng acceptance trước soak. Không tự đổi screen/window hay bật microphone ngoài grant.

**Đầu ra:** ADR capture, compatibility matrix và test profiles. **Gate:** ghi/đọc được video+audio fixture thật; máy không hỗ trợ được ghi unsupported thay vì mock pass.

## WA06.P2 — Capture worker và bounded media pipeline

**Đầu vào:** P1 và integration-host lifecycle.

1. `WA06.P2.T1`: launch capture độc lập; pin version và resource allocation; handshake/health/liveness không phụ thuộc model loop.
2. `WA06.P2.T2`: GPU frames → encoder → segment writer qua bounded queues/shared handles khi hỗ trợ. Backpressure drop policy explicit và đo dropped frames.
3. `WA06.P2.T3`: audio routes có grant riêng, monotonic sync và drift tracking; device lost không âm thầm chuyển sang microphone khác.
4. `WA06.P2.T4`: pause/resume semantics quy định rõ timeline có/không gap trong export; control calls lặp không tạo hai sessions/segments ngoài ý muốn.

**Đầu ra:** worker ghi liên tục và metrics. **Gate:** LLM chậm hoặc UI đóng không chặn frames; queue/memory không tăng vô hạn.

## WA06.P3 — Segment ledger và crash recovery

**Đầu vào:** worker P2, artifact API và receipt contract.

1. `WA06.P3.T1`: segment lifecycle writing → finalized → verified; dùng staging/atomic publish theo storage contract. Metadata chứa hash/length/time span/codec và recovery_required cho tail.
2. `WA06.P3.T2`: persist segment receipt/manifest incrementally; sau crash đối soát file/metadata, giữ orphan để kiểm tra trước garbage collection.
3. `WA06.P3.T3`: host chết thì automation pause; capture giữ phiên đã được cấp quyền trong hạn grant và thêm interruption marker. Grant revoke/emergency stop vẫn có đường điều khiển tới capture.
4. `WA06.P3.T4`: low disk stop/finalize trước cạn dung lượng theo ngưỡng; target close, resize, GPU reset, sleep/resume và worker kill có recovery state rõ.

**Đầu ra:** recovery manifest và fault handling. **Gate:** finalized segments decode được; báo chính xác đoạn chưa xác minh/mất, không gắn toàn file “thành công” giả.

## WA06.P4 — Recording UI và export

**Đầu vào:** control/status/segment APIs.

1. `WA06.P4.T1`: target picker, consent/grants, profile, output location, start/pause/resume/stop; hiển thị active target và audio routes.
2. `WA06.P4.T2`: preview lấy mẫu giới hạn, không full frames vào context; hiển thị drops/drift/disk low/degraded encoder và recovery markers.
3. `WA06.P4.T3`: export từ finalized segments vào artifact mới, kiểm decode/duration/audio sync; giữ nguồn khi export fail, không overwrite evidence gốc.
4. `WA06.P4.T4`: retention tôn trọng refs của task/lesson/candidate; screenshot/audio/video classification và redaction policy áp dụng như artifacts khác.

**Đầu ra:** recording vertical slice có playable artifact. **Gate:** reopen UI attach đúng phiên, pause/stop đồng nhất worker state, output được kiểm độc lập.

## WA06.P5 — Soak và resource contention

**Đầu vào:** profiles/ngưỡng P1, candidate capture binary đã pin.

1. `WA06.P5.T1`: chạy soak dài theo thời lượng đã chốt; ghi GPU/CPU/memory/disk, frame drops, drift, output duration và decode coverage.
2. `WA06.P5.T2`: lặp UI kill, host kill, capture kill, low disk, target close/resize, audio loss, sleep/resume và GPU reset khi môi trường cho phép.
3. `WA06.P5.T3`: chạy cùng engine workload hoặc fixture GPU load; resource admission phải giữ quality policy hoặc báo downgrade đúng, không treo task.

**Đầu ra:** hardware evidence bundle, maturity theo profile. **Gate:** chỉ profile đã qua đo thật được advertised supported.

| ID | Tình huống | Oracle |
|---|---|---|
| WA06-T01 / S08 | Kill capture giữa segment | Finalized segments decode; tail recovery_required |
| WA06-T02 / S15 | Disk xuống dưới reserve | Stop/finalize có reason; không silently truncate |
| WA06-T03 | UI/host crash | Recording tiếp tục theo policy; automation pause |
| WA06-T04 | Target/audio/GPU/sleep changes | State rõ; không đổi target/grant ngầm |
| WA06-T05 | Long soak + GPU contention | Bounded resources; duration/drop/drift trong ngưỡng profile |

## Rollback và bàn giao

Không hot-swap binary giữa phiên recording. Disable profile lỗi cho session mới, cho phiên hiện tại finalize hoặc stop có receipt; giữ worker cũ đến khi drain. Rollback encoder không sửa segment gốc. Bàn giao WA07 capture tool contract/viewport artifact verification và WA10 hardware support matrix. PR theo spike → worker → segments/recovery → UI/export → soak.
