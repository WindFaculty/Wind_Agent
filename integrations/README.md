# Integrations (WA05) — framework tích hợp

`integrations/` chỉ chứa **framework** tích hợp: SDK hợp đồng, execution gate và
lớp MCP. Mọi app tool, MCP call, script và skill của skill đều đi qua **một**
execution gate duy nhất. Tính năng hướng người dùng (browser, desktop, capture,
research, Unity, Unreal, Blender, Meshy, VS Code) **không** ở đây — chúng nằm ở
[`features/`](../features/CAPABILITY.toml), xem [`features/`](../features).

Gate sở hữu validation, authorization, resource lease, dispatch, receipt,
verification và evidence; adapter chỉ sở hữu cơ chế của một hệ thống ngoài.

```text
integrations/sdk/wind-integration-sdk    hợp đồng: ToolDefinition, handshake, receipt,
                                        catalog, ma trận replay theo effect class,
                                        conformance harness
integrations/host/wind-integration-host  execution gate duy nhất, vòng đời plugin,
                                        framed RPC, cô lập tiến trình
integrations/mcp/wind-integration-mcp    validate schema/protocol MCP qua cùng gate
```

Ba crate này là capability `integrations` (`integrations/CAPABILITY.toml`);
chín crate tính năng là capability `features` (`features/CAPABILITY.toml`).

## IF YOU NEED TO CHANGE

| Area | Path |
|---|---|
| Gate pipeline / phases | `host/wind-integration-host/src/gate.rs` |
| Host dispatch surface, reconcile report | `host/wind-integration-host/src/host.rs` |
| Plugin manifests, lazy start, crash state | `host/wind-integration-host/src/plugin.rs` |
| Framed RPC transport và giới hạn frame/queue | `host/wind-integration-host/src/transport.rs` |
| Tiến trình plugin và health | `host/wind-integration-host/src/process_plugin.rs` |
| Launch spec của plugin | `host/wind-integration-host/src/launcher.rs` |
| Fault injection cho test | `host/wind-integration-host/src/fault.rs` |
| Operation/receipt store port | `host/wind-integration-host/src/store.rs` |
| Tool/handshake/receipt contracts | `sdk/wind-integration-sdk/src/{contract,handshake,receipt}.rs` |
| Effect-class replay matrix | `sdk/wind-integration-sdk/src/effect.rs` |
| Catalog discovery và version pinning | `sdk/wind-integration-sdk/src/catalog.rs` |
| Conformance checks dùng lại được | `sdk/wind-integration-sdk/src/conformance.rs` |
| MCP deployment validation | `mcp/wind-integration-mcp/src/protocol.rs` |
| Manifest MCP khai báo cùng crate | `mcp/wind-integration-mcp/integration.toml` |
| Capability/ownership của framework | `CAPABILITY.toml` |
| Gate acceptance tests (T01–T06) | `../tests/system/integration_gate/` |

Feature dùng framework này (mỗi feature có README/ARCHITECTURE riêng):

| Feature | Tài liệu |
|---|---|
| VS Code | `../features/coding/wind-integration-vscode/README.md` |
| Browser | `../features/browser/wind-integration-browser/README.md` |
| Desktop control | `../features/desktop-control/wind-integration-desktop/README.md` |
| Capture / recording | `../features/recording/wind-capture/README.md` |
| Research | `../features/research/wind-integration-research/README.md` |
| Unity | `../features/film/unity/wind-integration-unity/README.md` |
| Unreal | `../features/film/unreal/wind-integration-unreal/README.md` |
| Blender | `../features/film/blender/wind-integration-blender/README.md` |
| Meshy | `../features/film/meshy/wind-integration-meshy/README.md` |

## Invariants

- một thao tác không có grant bị từ chối trước khi bất kỳ adapter nào được gọi;
- plugin crash/hết thời gian/sai phiên bản không làm sập host; kết quả là typed
  failure hoặc `OUTCOME_UNKNOWN`, không bao giờ retry mù;
- response của một submit bị mất được reconcile bằng external operation id,
  không bao giờ submit lại;
- tọa độ cũ không bao giờ được click: phải observe lại môi trường hoặc hủy hành
  động;
- text trang không đáng tin không thể mở rộng grant, và secret không bao giờ tới
  model;
- mỗi tài nguyên desktop có đúng một interaction owner, do resource lease ép buộc.
