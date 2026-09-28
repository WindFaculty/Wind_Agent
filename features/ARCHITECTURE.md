# features — architecture

Capability `features`, root `features` (`features/CAPABILITY.toml`). 9 crate
tích hợp trả lời "người dùng muốn làm gì với ứng dụng ngoài": một extension
editor, một trình duyệt, desktop Windows, màn hình, một câu hỏi nghiên cứu, và
pipeline 3D. Không crate nào giữ business logic của ứng dụng đó; mỗi crate sở
hữu **contract** của tác động, khai bridge/backend port cho phần hiệu lực thật,
ship fixture tất định sau port để CI chạy được, và chỉ được gọi qua integration
SDK.

Trang này là authority của capability, không phải của từng crate. Mỗi crate có
`README.md` riêng với bảng routing chi tiết (xem [`README.md`](README.md)).

## Tách capability: `features` và `intelligence` là hai capability

`features/coding/` nằm trong cây này nhưng **không thuộc** capability `features`.
Nó là capability thứ hai, `intelligence`, root `features/coding`, một crate duy
nhất `wind-code-intelligence` (`features/coding/CAPABILITY.toml`).

**Hai manifest chồng lấn nhau là cố ý. Không gộp lại, không "dọn" đi.**

Lý do tồn tại: `features/CAPABILITY.toml` khai

```toml
dependencies = ["execution", "intelligence", "kernel", "security", "workspace"]
```

tức cạnh phụ thuộc chạy theo chiều **`features` → `intelligence`**. `intelligence`
nằm ở phía nguyên thủy hơn: `wind-code-intelligence` là domain thuần, không
phụ thuộc crate workspace nào, và capability `agent` cũng khai dependency tới nó
(`agent/CAPABILITY.toml`). Nếu gộp `wind-code-intelligence` vào capability
`features`, cạnh đó biến mất: capability gộp sẽ vừa chứa domain
`wind-code-intelligence` vừa chứa adapter tích hợp, mọi capability cần
intelligence (`agent`, và chính `features`) sẽ phải phụ thuộc vào cả gói
adapter — tức là đảo chiều cạnh phụ thuộc, biến domain thành phụ thuộc của
adapter. Đó là lý do tách.

Hệ quả cần nhớ khi sửa tài liệu: `wind-code-intelligence` **không** sở hữu
`agent/context/wind-context`. Context thuộc capability `agent` (root `agent`).
Xem [`coding/ARCHITECTURE.md`](coding/ARCHITECTURE.md) §Dependency position.

## Authority

| Quyết định | Owner |
|---|---|
| Capability này gồm crate nào, entrypoint nào? | `features/CAPABILITY.toml` |
| Một vertical có được phép làm gì với app ngoài? | allowlist trong bridge crate (`features/coding/wind-integration-vscode/src/bridge.rs` `EXTENSION_COMMANDS`) |
| Có backend thật hay chỉ fixture? | ma trận tương thích của từng crate: `compatibility.md` (wind-capture, research, unity, unreal, resolve) hoặc mục `## Compatibility matrix` trong `README.md` (browser, vscode, desktop); blender và meshy **chưa có** ma trận nào |
| Tác động bên ngoài được ghi lại trước hay sau? | operation id / request id trong `features/film/unity/wind-integration-unity/src/bridge.rs` và `features/recording/wind-capture/src/control/recording.rs` |
| Artifact, retention, workspace authority | `runtime/workspace/wind-workspace` — không phải ở đây |
| Allow/ask/deny, risk, approval, grant | `runtime/security/wind-security` — không phải ở đây |
| Tool descriptor, call validation, execution | `runtime/execution/wind-tooling` + `infrastructure/adapters/wind-adapters/src/tools/pipeline/` |
| Plugin lifecycle, host, MCP | `integrations/` — framework chung, không phải vertical |
| Wiring feature vào runtime | `runtime/wind-runtime/src/composition/` |

## Owned state (không đầy đủ)

`owned_tables` **rỗng**, và đây là đúng: không feature crate nào sở hữu bảng
SQLite. Chúng trả về path + hash + receipt; persistence thuộc
`wind-adapters`/`wind-workspace`.

`owned_state_machines` khai 7 tên; 4 tên có kiểu/enum thật, 3 tên không:

| Tên khai trong manifest | Có kiểu/enum tương ứng trong mã nguồn |
|---|---|
| `encoder_selection` | `EncoderSelection` — `features/recording/wind-capture/src/encoding/mod.rs` |
| `interaction_lease` | `InteractionLease` — `features/desktop-control/wind-integration-desktop/src/lease.rs` |
| `recording_state` | `RecordingState` — `features/recording/wind-capture/src/control/recording.rs` |
| `segment_ledger` | `SegmentLedger` — `features/recording/wind-capture/src/segments/mod.rs` |
| `research_provenance` | không có; provenance là thuộc tính của `SourceRecord` ở `features/research/wind-integration-research/src/source.rs` |
| `unity_bridge_recovery` | không có; recovery là hành vi `RECONCILE` mô tả ở `features/film/unity/wind-integration-unity/src/bridge.rs` |
| `unreal_bridge_recovery` | không có; cùng hình dạng với Unity, ở `features/film/unreal/wind-integration-unreal/src/bridge.rs` |

Ba tên cuối là **nhãn mô tả**, không phải định danh có thể resolve: không test
hay script nào đọc `owned_state_machines` và đối chiếu nó với mã nguồn, nên
manifest không tự bắt được sự lệch này. Khi sửa manifest hoặc thêm state
machine mới, hãy dùng tên khớp với một kiểu thật và thêm một test resolve tên
đó; đừng chỉ thêm một dòng chuỗi.

## Invariants

1. **Port trước, fixture sau** — mọi vertical khai một bridge/backend port và
   ship fixture tất định sau port đó. CI chạy được không cần browser thật,
   không cần UI Automation, không cần credit.
2. **Thiếu backend là capability gap** — không bao giờ đoán API và không bao giờ
   báo thành công giả. Ma trận tương thích của crate nào có (xem dòng trên) nói
   rõ backend nào thật, backend nào chưa có.
3. **Trạng thái thật là oracle** — sau một tác động, trạng thái được đọc lại từ
   hệ thống đích (scene serialize, buffer revision, hash asset), không tin vào
   ảnh chụp màn hình hay log của chính mình.
4. **Ghi tác động trước, hiệu lực sau** — operation id, request id và lease được
   ghi **trước** khi tác động xảy ra. Mất phản hồi hoặc crash ⇒ `RECONCILE`
   (đọc lại trạng thái đã commit), không phải replay mù.
5. **Không ghi đè thay đổi của người dùng** — buffer đã bẩn (VS Code) và
   revision cũ (engine asset) đều bị từ chối với mã lỗi tường minh thay vì bị
   ghi đè.
6. **Lease là duy nhất** — mỗi tài nguyên ghi (project Unity, `.blend`, cửa sổ
   desktop) có đúng một writer lease; một lease bị chiếm thì chờ hoặc từ chối.
7. **Đường dẫn bị từ chối trước khi mở** — authority và protected path do
   `wind-workspace` quyết trong tool pipeline, trước khi crate feature được
   gọi; feature crate không tự quyết lại và không tự mở handle ngoài scope.
8. **Media không đi qua control plane** — control mang command và metadata, không
   mang buffer: schema khai `request_id`/`recording_id`/`target_id`/`state` và
   không khai byte nào (`features/recording/wind-capture/src/adapter.rs`),
   `ControlReceipt` chỉ có id, state và cờ applied/replayed
   (`.../src/control/recording.rs`), còn `Frame` mang timestamp chứ không mang
   pixel (`.../src/video/mod.rs`). Media đi port khác và được ghi theo path
   (`FFmpegTool::encode_motion_clip` nhận `out: &Path`). Capture hiện chạy
   **trong tiến trình** — xem §Deferred.
9. **Idempotent theo request id** — mọi control call có tác động mang request id;
   replay trả lại receipt đầu tiên, không hiệu lực lần hai.
10. **Không giả định engine ngoài version lock** — Blender khoá series 4.5.x và
    Unreal 5.8.x (`LOCKED_SERIES_MAJOR`/`MINOR`); cả hai probe rồi trả
    `VersionLocked` khi lệch. `FFmpegTool::discover` của `wind-capture` cũng
    khoá major 8 (`PINNED_FFMPEG_MAJOR`) và từ chối cả banner không chứng minh
    được major. **Nhưng `MasterEncoder::discover` bên Unreal không kiểm phiên
    bản** (`features/film/unreal/wind-integration-unreal/src/timeline.rs` chỉ
    cần `ffmpeg -version` exit 0), nên "FFmpeg khoá major 8" không phải luật
    chung của capability. Unity không khoá tuyệt đối mà khoá *series tối thiểu*
    cộng ma trận operation được hỗ trợ, nên một operation chưa được probe là
    capability gap chứ không phải lời gọi đoán.
11. **Không credit nào bị trả hai lần vô tình** — ngân sách Meshy là credit
    ledger riêng, tác động ngoài đã có id thì chỉ resume, không re-render.

## Dependency position

```text
wind-kernel        wind-integration-sdk        wind-security (grant: screen/mic)
        ▲                    ▲                          ▲
        └────────────────────┼──────────────────────────┘
                             │
        features/coding/wind-integration-vscode      (kernel + sdk)
        features/browser/wind-integration-browser    (kernel + sdk)
        features/desktop-control/wind-integration-desktop
        features/recording/wind-capture              (kernel + sdk + security)
        features/research/wind-integration-research  (kernel + sdk + security)
        features/film/blender/wind-integration-blender      (sdk)
        features/film/meshy/wind-integration-meshy          (sdk)
              ▲                    ▲
              └──┬─────────────────┘
                 │ features/film/unity/wind-integration-unity
                 │ features/film/unreal/wind-integration-unreal
                 │   (sdk + kernel + security + blender + meshy)
        ▲
        │  composition
runtime/wind-runtime
```

Cạnh crate ở trên là cạnh thật trong `Cargo.toml` từng crate. `dependencies` của
manifest là cạnh **capability**: `workspace` và `execution` không xuất hiện ở
cạnh crate nào vì authority và tool pipeline nằm giữa — feature crate được gọi
qua `infrastructure/adapters/wind-adapters/src/tools/pipeline/`, và chính đó nơi
`wind-workspace` quyết authority trước khi crate chạy.

Capability `features` không giữ crate domain thuần nào: nó giữ contract và
adapter trên port. Capability `intelligence` nằm ở phía bị phụ thuộc
(`features` → `intelligence`) và là domain thuần — không Tree-sitter, SQLite,
filesystem hay kiểu OS nào đi qua ranh giới `wind-code-intelligence`.

## Tests

| Evidence | File |
|---|---|
| VS Code bridge + buffer conflict | `features/coding/wind-integration-vscode/tests/presentation_tests.rs` |
| Browser actions / selectors | `features/browser/wind-integration-browser/tests/browser_actions_tests.rs` |
| Desktop interaction lease | `features/desktop-control/wind-integration-desktop/tests/lease_tests.rs` |
| WA05 browser + desktop acceptance | `tests/system/integration_gate/browser.rs`, `tests/system/integration_gate/desktop.rs` |
| WA06 recording gates | `tests/system/recording/gates.rs`, `tests/system/wp06_recording.rs` |
| WA07 research + engine recovery | `tests/system/engine_recovery/gates.rs` |
| WP09/WP10/WP11/WP13 film pipeline | `tests/system/wp09_meshy_asset.rs`, `tests/system/wp10_blender_interchange.rs`, `tests/system/wp11_unreal_cinematic.rs`, `tests/system/wp13_unity_slice.rs` |

Các system gate là `[[test]]` target của `wind-runtime` với feature
`system-gates`; thiếu feature đó thì cargo **bỏ qua** target chứ không fail, nên
một lần chạy xanh không phải bằng chứng gate đã chạy.

## Deferred

- Bridge thật cho browser (CDP/Playwright) và UI Automation: chưa có, đã ghi
  rõ trong compatibility matrix.
- Capture ở tiến trình riêng: **ý định, chưa xây**. `wind-capture` không khai
  `[[bin]]`, repo không có `config/integrations.toml` nào, và `prepare_plugin`
  (`runtime/wind-runtime/src/composition/integrations.rs`) chỉ dựng
  `ProcessPlugin` cho plugin được cấu hình — lúc thiếu file cấu hình nó trỏ về
  `wind-blender-plugin.exe`, không phải capture. `CaptureAdapter` implement
  `IntegrationAdapter` trong tiến trình và hiện không được register ở đâu cả.
- Validator resolve `owned_state_machines`/`owned_tables` tới định danh thật:
  chưa có test nào làm việc này; đó là lý do bảng ở §Owned state tồn tại bằng
  văn bản thay vì bằng gate.
