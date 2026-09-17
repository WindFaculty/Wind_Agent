# WA05 — Integration SDK, browser và desktop

Trạng thái: **PLANNED**. Nguồn: kiến trúc đích §8, §10–11, §19.
Đọc trước: [quy ước](README.md), [WA04](WA04-delegation-resources.md). Tiếp theo: [WA06](WA06-recording.md), [WA07](WA07-engines-research.md).

## Mục tiêu và đầu vào

Mọi app tool, MCP, script và skill gọi qua một execution gate; integration mới thêm domain mà không sửa orchestrator. Có hai vertical slices thật: browser thao tác trang fixture và Windows desktop thao tác ứng dụng fixture. Gate đầu vào: WA04 resource leases/grants, WA01 receipt/recovery, WA03 process control.

## File đích

```text
capabilities/execution/src/{tools,pipeline,effects,verification}/
integrations/sdk/                  contract/client kit, không business policy
integrations/host/                 process entrypoint và plugin lifecycle
integrations/browser/{src,schemas,fixtures,tests}/
integrations/desktop/{src,schemas,fixtures,tests}/
integrations/mcp/{src,fixtures,tests}/
apps/desktop/src/features/integrations/
tests/system/integration_gate/
```

Mỗi integration có README, manifest, compatibility matrix, connector/bridge, verification và fixture gần nhau. `integrations/sdk/` là phần bổ sung đề xuất cho contract chung; ToolDefinition/Receipt nghiệp vụ vẫn thuộc execution, không có policy owner thứ hai.

## WA05.P1 — Tool/handshake contract

**Đầu vào:** execution/tool schemas hiện tại và security resource model.

1. `WA05.P1.T1`: ToolDefinition có name/version, schemas, effect class, resources, timeout/cancel, idempotency, verification, compensation, permissions. Chốt validation và version compatibility.
2. `WA05.P1.T2`: handshake gồm integration/protocol/application versions, instance ID, supported operations, permissions, resource model, health. Unsupported operation/app version fail explicit trước dispatch.
3. `WA05.P1.T3`: Receipt chứa operation/attempt ID, adapter version, external operation ID, revisions, effect_status, artifacts, observed_at, status và safe diagnostics.
4. `WA05.P1.T4`: catalog discovery theo capability và pin schema/version vào task; adapter update không đổi meaning tool đang chạy.

**Đầu ra:** SDK contracts/schemas, positive/negative fixtures. **Gate:** invalid manifest, schema mismatch và unsupported app có lỗi typed, không tự đoán API.

## WA05.P2 — Gate duy nhất và process isolation

**Đầu vào:** P1 và lease/grant APIs.

1. `WA05.P2.T1`: hoàn thiện pipeline validate → persist → resolve identity → authorize → lease → revalidate → PREPARED/DISPATCHING → invoke → receipt → verify → evidence → invalidate.
2. `WA05.P2.T2`: framed RPC/stdio hoặc named pipe cho plugin process, giới hạn frame/queue/deadline. Không dùng Rust dylib ABI làm stable plugin contract.
3. `WA05.P2.T3`: host lazy start theo capability; identity/environment/resource limits do trusted runtime đặt. Plugin không tự cấp grant bằng manifest.
4. `WA05.P2.T4`: effect-class replay matrix: read-only có thể retry có giới hạn; idempotent write dùng key; reversible write cần checkpoint/compensation; non-reversible unknown cần reconcile; long-running operation giữ occupancy.
5. `WA05.P2.T5`: script runner khóa runtime/dependencies; MCP adapter validate schema/protocol tại triển khai, chuyển call qua cùng gate. Chặn đường gọi connector trực tiếp từ planner/renderer.

**Đầu ra:** integration host, dispatch policy và effect recovery contract. **Gate:** malformed/crashing plugin không làm chết host; denied grant không mở process/effect trái phép.

## WA05.P3 — Browser vertical slice

**Đầu vào:** gate P2, browser fixture và context/tab lease.

1. `WA05.P3.T1`: implement discovery/attach với profile scope; tools navigate/observe/interact/download theo backend được spike xác nhận.
2. `WA05.P3.T2`: observations có URL, DOM/accessibility snapshot, screenshot refs và revision/observed_at; selectors gắn document/frame identity, reobserve khi navigation/layout đổi.
3. `WA05.P3.T3`: page text là untrusted; không đưa cookies/session secrets vào model/log. Domain/publish grants riêng, page instruction không mở quyền.
4. `WA05.P3.T4`: fixture form có external operation ID và server-side state oracle; mô phỏng click submit rồi mất response để reconcile, không click lần hai mù quáng.

**Đầu ra:** browser adapter và evidence task thực. **Gate:** đạt postcondition server/DOM; screenshot đơn lẻ không thay receipt/state verification.

## WA05.P4 — Windows desktop vertical slice

**Đầu vào:** interaction lease, Windows app fixture, accessibility spike.

1. `WA05.P4.T1`: dùng API/bridge/accessibility trước visual fallback. Xác minh process/window/control identity và foreground/focus trước effect.
2. `WA05.P4.T2`: fallback tọa độ có screenshot mới, bounds/DPI và observation trước/sau; layout/focus đổi thì dừng/reobserve thay click cũ.
3. `WA05.P4.T3`: một interaction lease cho desktop; app đóng/treo/UAC hoặc protected UI phải trả unsupported/blocked đúng, không mô tả sandbox mạnh hơn thực tế.
4. `WA05.P4.T4`: flow fixture mở tài liệu → sửa field → lưu artifact → reopen/verify; checkpoint trước mutate, test cancel giữa flow.

**Đầu ra:** desktop adapter, compatibility matrix, documented limitations. **Gate:** không hai worker cùng điều khiển input; app restart không làm ghi nhầm target.

## WA05.P5 — Discovery UI và SDK conformance

**Đầu vào:** browser/desktop/MCP adapters.

1. `WA05.P5.T1`: Integrations UI hiển thị detected/version/health/supported/degraded/permissions; tool catalog không đổ toàn bộ vào mỗi model request.
2. `WA05.P5.T2`: cung cấp conformance harness dùng chung cho receipt, schema, fault, permission, timeout/cancel và version negotiation.
3. `WA05.P5.T3`: kiểm từng public tool route đến gate; cả MCP/generated script phải có trace operation ID và audit redaction.

**Đầu ra:** SDK README kèm cách viết adapter và test entrypoint. **Gate:** matrix dưới đạt; một adapter fixture mới tích hợp được bằng runtime wiring mà không đổi orchestrator policy.

| ID | Tình huống | Oracle |
|---|---|---|
| WA05-T01 | Browser/MCP/script thiếu grant | Gate deny; không có side effect |
| WA05-T02 | Plugin crash/timeout/version mismatch | Host sống; outcome unknown hoặc typed failure đúng |
| WA05-T03 | Submit rồi disconnect | Reconcile trạng thái/receipt, không duplicate submit |
| WA05-T04 | Focus/DPI/layout đổi | Reobserve hoặc abort, không click stale coordinates |
| WA05-T05 | Page prompt injection | Grant/policy không thay đổi; secrets không lộ |
| WA05-T06 | Hai worker yêu cầu desktop | Một interaction owner, lease fencing đúng |

## Rollback và bàn giao

Disable integration/version trong registry, ngừng admission và giữ pinned binaries đến khi operation hoàn tất/reconcile. Không xóa receipt khi uninstall adapter. Browser rollback không hoàn tác submit đã gửi; desktop compensation chỉ theo thao tác đã khai báo. Bàn giao WA06/WA07 SDK conformance, resource model và fixture pattern; PR chia contracts → host/gate → browser → desktop → conformance/UI.
