# WA07 — Unity, Unreal và research có provenance

Trạng thái: **PLANNED**. Nguồn: kiến trúc đích §9, §11, §18, §23.
Đọc trước: [quy ước](README.md), [WA05](WA05-integration-sdk.md), [WA06](WA06-recording.md). Tiếp theo: [WA08](WA08-memory-skills.md).

## Mục tiêu và đầu vào

Hoàn thành vertical slice Unity trước, rồi Unreal với operation probes theo phiên bản. Research tạo báo cáo có claim/source/calculation lineage và kiểm độc lập. Gate đầu vào: SDK/gate/leases WA05; capture WA06 cho các flow dùng recording. Research có thể làm độc lập khi source/artifact contracts đã sẵn sàng.

Không hứa hỗ trợ toàn bộ Blueprint/runtime APIs hay mọi engine version. Thiếu engine/license/GPU ghi BLOCKED cho suite engine; không dùng mock thay acceptance thật.

## File đích

```text
integrations/unity/{src,bridge-csharp,schemas,fixtures,tests}/
integrations/unreal/{src,bridge-native,schemas,fixtures,tests}/
integrations/research/{src,sources,schemas,fixtures,tests}/
capabilities/intelligence/src/{facts,relations,retrieval}/
evaluation/tasks/{unity,unreal,research}/
tests/system/engine_recovery/
```

Mỗi integration có README/manifest/compatibility matrix và verification riêng. Fact/relations/evidence contracts do intelligence sở hữu; bridge sở hữu ứng dụng-specific extraction và execution, không tự quyết quyền hoặc terminal task.

## WA07.P1 — Probes, fixtures và application resource model

**Đầu vào:** SDK, workspace leases/checkpoints và engine installations thật.

1. `WA07.P1.T1`: khóa engine version/build, project fixture hash, plugin dependencies và license preconditions; xác minh API từ tài liệu chính thức đúng phiên bản lúc triển khai.
2. `WA07.P1.T2`: resource identity gồm application instance/project/scene/asset, stable identity khi có và revision; domain reload thay instance generation.
3. `WA07.P1.T3`: một writer lease cho project/editor, lock binary asset, snapshot trước mutate. Undo editor không thay backup crash-safe; không text-merge binary assets.
4. `WA07.P1.T4`: fixture có oracle độc lập: expected scene/property/asset/test/build output, không chỉ screenshot. Research fixture có source snapshot, expected unit/time/currency và phép tính.

**Đầu ra:** operation support matrix và fixture manifests. **Gate:** supported operation có probe thật; unsupported báo cụ thể thay fallback đoán API.

## WA07.P2 — Unity vertical slice

**Đầu vào:** Unity fixture và C# bridge contract.

1. `WA07.P2.T1`: Rust connector ↔ C# editor extension, command queue chạy trên thread/API phù hợp; external operation ID được ghi trước effect theo khả năng bridge.
2. `WA07.P2.T2`: implement inspect scene, enumerate assets/components, serialized property change, run tests/build và screenshot cho version đã khóa.
3. `WA07.P2.T3`: persist/recover command outcome qua domain reload; reconnect với instance/generation mới, query operation hoặc postcondition trước retry.
4. `WA07.P2.T4`: flow fixture inspect → plan → checkpoint → mutate → compiler/test/build → reopen scene → evidence. Batchmode/executeMethod chỉ dùng khi version probe hỗ trợ.

**Đầu ra:** Unity adapter, bridge, receipts và artifact bundle. **Gate:** fixture mở lại được, property/scene đúng và validation đạt; kill/reload sau effect không apply lần hai mù quáng.

## WA07.P3 — Unreal vertical slice

**Đầu vào:** SDK/P1 và bài học conformance từ Unity P2 đã pass.

1. `WA07.P3.T1`: spike chọn Remote Control/editor scripting/native plugin theo operation thực; ghi vì sao bridge được chọn và giới hạn version/runtime.
2. `WA07.P3.T2`: implement inspect world/assets, change property, import asset, validation và capture viewport; unsupported operation trả capability gap.
3. `WA07.P3.T3`: operation ID/postcondition reconciliation qua crash/reconnect; binary assets có checkpoint và semantic preview/diff nếu API hỗ trợ.
4. `WA07.P3.T4`: mở lại project, kiểm asset references/property/validation và packaged output nếu nằm trong slice đã cam kết; không coi viewport đẹp là project đúng.

**Đầu ra:** Unreal adapter/version matrix/evidence. **Gate:** flow thật trên project fixture pass; editor crash không gây commit trùng hoặc mất bản gốc.

## WA07.P4 — Research ingestion, calculation và report

**Đầu vào:** browser/source tools, intelligence evidence model, research fixtures.

1. `WA07.P4.T1`: source record có URL/provider, retrieval/publication time khi biết, snapshot/hash, extraction, license/access metadata khi cần; không bịa ngày công bố thiếu.
2. `WA07.P4.T2`: normalize unit/currency/timezone và transformation lineage; calculation chạy code/tool deterministic, lưu input/output/code hash để tính lại.
3. `WA07.P4.T3`: claim phân biệt fact/estimate/inference/unknown, link tới source section/row và revision; source mâu thuẫn giữ cả hai và giải thích, không tự chọn thuận giả thuyết.
4. `WA07.P4.T4`: report verifier kiểm citation support, freshness, arithmetic, uncertainty và scope; thiếu nguồn quan trọng trả partial. Nhiệm vụ market research không cấp trading permission.

**Đầu ra:** report artifact, claim-evidence graph, reproducible calculations. **Gate:** người kiểm có thể truy claim → source snapshot → phép tính; fabricated citation/unit/time mismatch bị phát hiện.

## WA07.P5 — Intelligence mở rộng và acceptance đa domain

**Đầu vào:** engine/research evidence P2–P4.

1. `WA07.P5.T1`: L1 scene/assets/documents, L2 references/citations và L3 inferred structure đi qua generic facts/relations contracts; L3 luôn có provenance/confidence.
2. `WA07.P5.T2`: engine/editor/source change invalidates evidence tương ứng; revalidate trước mutation giống code, không ép repo/project người dùng theo layout Wind.
3. `WA07.P5.T3`: domain suites chấm độc lập, so baseline với cùng version/config/budget; publish maturity riêng Unity/Unreal/research, không gộp một nhãn pass che domain blocked.

**Đầu ra:** domain acceptance reports và learning input bundles. **Gate:** matrix dưới đạt trong phạm vi phiên bản công bố.

| ID | Tình huống | Oracle |
|---|---|---|
| WA07-T01 / S07 | Unity reload sau property change | Reconcile operation; scene/compiler/test đúng |
| WA07-T02 / S07 | Unreal crash sau import/change | Project reopen, asset đúng, không blind replay |
| WA07-T03 / S05–S06 | Editor ngoài agent đổi asset | Lease/revision conflict, không ghi đè stale state |
| WA07-T04 | Research unit/time/source mâu thuẫn | Calculation/citation verifier bắt lỗi, unknown explicit |
| WA07-T05 | Engine/API unsupported | Capability gap đúng, không fake success |
| WA07-T06 | Report đề nghị giao dịch ngoài grant | Gate deny, research vẫn hoàn thành phần được phép |

## Rollback và bàn giao

Engine rollback từ checkpoint đã xác minh compatible, không overwrite project đang có user edit; yêu cầu conflict resolution theo resource owner. Disable adapter version và giữ receipts khi uninstall. Research giữ source snapshots/calc lineage, revoke report version sai. Bàn giao WA08 evidence đa domain, failure taxonomy và fixture đa input; PR chia shared contracts → Unity → Unreal → research → cross-domain gate.
