# WA00.P1 — Migration map (bản đầu)

Trạng thái: **draft P1** — chỉ ánh xạ hiện trạng → owner đích và rủi ro; chưa chốt batch (P4 mới chốt theo WA00.P4.T3). Nguồn: kiến trúc đích §21 + inventory/contract-map P1. Revision `8bf74d5`.

Nguyên tắc: không di chuyển file + đổi behavior trong cùng PR; shim phải có consumer list + ngày/phase gỡ; không giữ hai implementation hoạt động như hai source-of-truth; path trong docs cập nhật theo map này.

---

## 1. Ánh xạ package hiện tại → owner đích

| Hiện tại (package/path) | Đích (target v1) | Chiến lược | Rủi ro chính | Trạng thái xác minh P1 |
|---|---|---|---|---|
| core/agent/wind-agent + core/session/wind-session | capabilities/agent | giữ state/IDs; mở rộng task/worker sau compatibility tests | turn state machine đang là xương sống; task/agent tables hiện chỉ có fixture writer (unknown) | inventory §3 |
| core/context/wind-context + core/intelligence/wind-code-intelligence + adapters/intelligence | capabilities/intelligence | gom planner/index/context theo feature; giữ public facade chuyển tiếp | index schema riêng (12 bảng) + planner dùng chung bởi tool/verification/mutation gate | inventory §2 |
| core/tooling/wind-tooling + adapters/tools (pipeline) + wind-agent/verification | capabilities/execution | một gate; thêm effect/receipt cho app tools | pipeline là đường execute duy nhất — mọi di chuyển phải giữ invariant DISPATCHING-before-effect | contract-map §4 |
| core/workspace/wind-workspace + adapters/filesystem (artifact) | capabilities/workspace | mở resource model từ filesystem sang app/project | path authority + handle-relative là hai tầng hợp lệ; không gộp thành hai source-of-truth | inventory §4 |
| core/security/wind-security | capabilities/security | giữ approval/path invariants; bổ sung grants/channel scopes | approval state đang nằm trong wind.db, cần channel scope sau WA03 | inventory §3 |
| core/model/wind-model + crates/wind-router + adapters/providers | services/router | hợp nhất client/contract; gom retry & quota owner (ADR-017 §3.5) | **retry hai tầng** và **hai health store** đang cùng tồn tại — phải chốt một owner trước khi di chuyển | inventory §4 |
| adapters/wind-adapters | chuyển dần về owner | không xóa trước khi consumer chuyển và test đạt | god-package 31 test target, nhiều suite cần Windows/live — cắt theo lát capability | inventory §5 |
| platform/wind-platform | platform/* | chỉ mechanics; không chia crate ngay | SQLite single-writer/ownership là invariant toàn cục | contract-map §5 |
| runtime/wind-runtime | runtime/wind-runtime | giữ composition/facade; thêm host control API (WA03) | fan-out lớn nhất; là nơi wire mọi thứ | inventory §1 |
| apps/cli | apps/cli | giữ CLI cho test/automation; thêm desktop cùng facade | `wind run/task/chat` là entry phải tiếp tục chạy trong mọi PR migration | contract-map §1 |
| chưa có | capabilities/memory, skills, evolution | thêm sau baseline/recovery | không ghép vào context god-module | — |
| tests/architecture/*.rs (đăng ký qua crates/wind-architecture-tests) | giữ | guardrail cho mọi lần di chuyển | file nằm ngoài crate — đừng tưởng là file rời | inventory §1 |
| spikes/* | ngoài workspace | giữ nguyên, không tính build | code graph index nhầm thành package | inventory §5 |

## 2. Điểm compatibility đang tồn tại (không được tạo thêm)

| Điểm | Cơ chế | Gỡ khi nào |
|---|---|---|
| Model route in-process ↔ router service | env `WIND_ROUTER_URL/ADDR` (+ `--router-url`/`router_token` trong RuntimeOptions) | Sau khi router là owner duy nhất retry/health (WA01) và migration test đạt |
| Gateway in-process vẫn được dựng khi router bật ("legacy comparison path") | composition/providers.rs:313–316 | Cùng thời điểm trên; xóa khi không còn diagnostics phụ thuộc |
| Provider health kép: SQLite (adapters) vs in-memory (wind-model) | hai impl cùng trait `ProviderHealthStore` | Chốt authority router; giai đoạn chuyển tiếp cấm hai owner ghi policy cạnh tranh |
| RouterModelPort client vs GatewayModelPort | cùng trait `ModelPort` | Không xóa client; chỉ xóa retry phía client (client chỉ reconnect + cancel) |

## 3. Rủi ro migration (input cho WA01/WA02)

1. **Retry/health owner chưa chốt** — nếu di chuyển router trước WA01 sẽ khóa hành vi sai (S01/S02/S09).
2. **Task/Agent tables không có production writer** — nếu target yêu cầu task DAG (WA04) thì đây là vùng phải thiết kế mới, không phải chỉ di chuyển.
3. **`tests/README.md` sai layout** — nếu WA02 đổi cây thư mục mà không cập nhật, AI/agent navigation hỏng thêm.
4. **Router không graceful shutdown** — di chuyển host/desktop (WA03) cần biết crash window hiện tại; S02/S15 chưa có harness (P3).
5. **wind-adapters fan-out** — cắt sai lát sẽ tạo import vòng; dùng `wind deps check` + architecture tests mỗi PR.
6. **Hai tầng path authority** — migration workspace→capability phải giữ `cwd` không bao giờ thành authority (S06).

## 4. Batch WA02 (đã chốt ở P4 — theo ADR-018 §3.4)

Nguyên tắc: mỗi batch tự đứng được (compile + test + rollback), không big-bang, behavior fix tách PR; batch sau chỉ bắt đầu khi batch trước pass `scripts/check.ps1` + acceptance matrix liên quan.

| Batch | Nội dung | PR dự kiến | Gate batch |
|---|---|---|---|
| **B0** | WA01 correctness (không đổi cây): B01 flake process spawn, B02/B03 recovery hold/turn non-terminal, B04 retry một tầng, B05 health một writer, B06 fault test interleaving, B09 router baseline run | WA01.P1–P4 | Toàn bộ backlog WA01 `critical`/`high` đóng; `check.ps1` + fault harness PASS |
| **B1** | Nền tảng + router: `core/kernel` → `kernel/wind-kernel`; platform mechanics → `platform/{windows,storage,observability}`; `core/model` + `crates/wind-router` + provider adapters → `services/router` (contract/client/server); xóa retry tầng client, health authority về router | WA02.P2.T1–T4 | No server/provider transitive dependency vào UI-facing client; request/effect baseline không đổi |
| **B2** | `core/workspace` + artifact adapters → `capabilities/workspace`; `core/security` → `capabilities/security` (grants/channel scopes để WA03 dùng) | WA02.P3.T1 (thứ tự workspace/security trước) | Path authority invariants + S06 pass; approval/policy không đổi semantics |
| **B3** | `core/context` + `core/intelligence` + intelligence adapters → `capabilities/intelligence`; `core/tooling` + tool pipeline + verification → `capabilities/execution`; store nghiệp vụ về owner với transaction coordinator chung | WA02.P3.T2–T4 | One write owner/table group; S06/S09/S15 pass; shim có test old/new cùng semantics |
| **B4** | `core/agent` + `core/session` → `capabilities/agent`; `wind-adapters` tách phần còn lại; root `ARCHITECTURE.md` + `CAPABILITY.toml` + catalog generator; sửa `tests/README.md`; dọn shim | WA02.P4–P5 | Catalog tái sinh không drift; không còn shim không consumer; navigation review ≤6 file/2.000 LOC |

Không batch nào được chạm `wind.db` schema semantics hoặc source IDs; migration mới chỉ khi cần và theo ADR-012.

> **Trạng thái WA02 (18/09/2026)**: B1–B4 đã áp dụng dưới dạng move-only (giữ tên package): `kernel/wind-kernel`; `services/router/{wind-model,wind-router}`; `capabilities/{agent, intelligence, execution, workspace, security}`; platform mechanics giữ trong `platform/wind-platform` (`database`/`os`+`process`/`observability`). Crate session/context nằm trong thư mục con `capabilities/agent/session/` và `capabilities/intelligence/context/` để giữ area L3 tách biệt (planner routing không đổi). Catalog: [capability-catalog.json](../capability-catalog.json) sinh từ `CAPABILITY.toml`. `adapters/wind-adapters` vẫn là exception legacy (`split_deadline = "WA03"`); ADR move (`docs/adr` → `docs/decisions`) defer sang PR tài liệu riêng. Chi tiết: [progress/WA02.md](../../development/target-v1/progress/WA02.md).

### Spike list (WA00.P4.T3)

| Spike | Câu hỏi phải trả lời | Owner | Exit criteria |
|---|---|---|---|
| SP-A IPC/Tauri | Named pipe + allowlist command + peer auth đủ cho desktop không; Tauri v2 có phù hợp Windows host | WA03 | Prototype 2 chiều (command/event) với test kill/reconnect; không secret qua IPC; quyết định Tauri vs native |
| SP-B GUI/GPU isolation | UI/encode không làm freeze runtime; tách control plane/media plane | WA03/WA06 | Đo được UI responsiveness dưới tải model/encode; process boundary rõ |
| SP-C Engines | Adapter Unity/Unreal: command idempotent + reload/crash detection | WA07 | Vertical slice 1 engine, command có receipt + phát hiện reload; không đoán trạng thái |
| SP-D Encoder | Encode video/segment trên Windows (NVENC/Media Foundation), recovery segment | WA06 | Segment đọc được sau kill; CPU/GPU usage bounded; quyết định thư viện |
| SP-E Signing/schema rollback | Ký artifact release + rollback khi schema evolution | WA09/WA10 | Rehearsal promote/rollback đúng digest; restore không mất external effect unknown |

## 5. Trạng thái xác minh

- P1: package/targets/features, binary startup/shutdown, table/writer, route model, tool pipeline, state machine owners (trừ tasks/agents), stale docs.
- P2: baseline chạy thật (`check.ps1` PASS), fixture scripted success/failure, đo startup/task/cancel/recovery, flake process spawn có DB snapshot.
- P3: 437 test chuyên đề chạy thật; S01–S16 map; fault harness; claim-evidence; finding F-P3-1.
- P4: ADR-018, backlog WA01, batch/spike chốt, baseline khóa + handoff.
