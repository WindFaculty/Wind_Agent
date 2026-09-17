# WA08 — Memory có nguồn và skill package có version

Trạng thái: **PLANNED**. Nguồn: kiến trúc đích §9, §15–16, §18–19, §23.
Đọc trước: [quy ước](README.md), [WA07](WA07-engines-research.md). Tiếp theo: [WA09](WA09-evolution-beta.md).

## Mục tiêu và đầu vào

Thu evidence sau run, rút lesson có scope/expiry và tạo skill package kiểm chứng được. Memory không thay source-of-truth, skill không cấp quyền mới. Gate đầu vào: WA04 budget/pins, WA05 execution gate, evidence domain cần học đã có baseline; WA07 cung cấp fixture engine/research khi dùng các domain đó.

WA08 có thể draft, static-check, dry-run bằng tools đã được cấp quyền và đăng ký package beta. Arbitrary generated executable hoặc tự sửa runtime không chạy tự chủ trước khi boundary WA09 đạt gate; package cần quyền này ở trạng thái chờ boundary. Đây là dependency kỹ thuật, không vòng lặp yêu cầu WA09 trước khi có package để đánh giá.

## File đích và data ownership

```text
capabilities/memory/src/{collection,lessons,retrieval,invalidation}/
capabilities/skills/src/{manifest,registry,resolver,generation}/
skills/builtin/<skill-id>/<version>/
  SKILL.md, manifest.toml, provenance.json
  schemas/, tests/, examples/, scripts/ (nếu cần)
apps/desktop/src/features/{memory,skills}/
evaluation/tasks/{memory,skills}/
```

Memory sở hữu memory_entries/evidence_links; skills sở hữu skill_versions/installations. Table groups nằm trong `wind.db` của channel, artifact bytes ở workspace store. Không tạo một DB riêng cho mỗi capability và không cho skill sửa trực tiếp registry tables.

## WA08.P1 — RunEvidenceBundle và collector

**Đầu vào:** task/attempt/receipt/artifact/verdict/usage APIs.

1. `WA08.P1.T1`: định nghĩa bundle có spec/criteria, versions, revisions, receipts, model request summaries, artifacts, cost/timing, verdict và feedback; không thu private chain-of-thought.
2. `WA08.P1.T2`: collector chạy nhẹ sau terminal hoặc interruption, idempotent theo run/version. Thu thiếu dữ liệu ghi unknown, không bỏ failure runs khỏi tập học.
3. `WA08.P1.T3`: redact/classify trước learner; artifact retention giữ refs đang được bundle/lesson/candidate dùng. Sensitive source không tự thành skill chia sẻ.
4. `WA08.P1.T4`: queue phân tích bounded, learning budget riêng; batch/trigger lỗi mới hoặc lặp lại, giới hạn số candidate/depth. Không tự học từ learner rồi tạo vòng task vô hạn.

**Đầu ra:** bundle contract, collector/store và privacy tests. **Gate:** cùng run collect lặp không nhân records/cost; crash thiếu evidence vẫn có bundle với unknown.

## WA08.P2 — Lesson lifecycle và invalidation

**Đầu vào:** bundles đã redact và source revision model.

1. `WA08.P2.T1`: lesson có source_run_ids, scope, confidence, applicability, contradictions, created/last_verified, expiry, version và status proposed/validated/active/deprecated/revoked.
2. `WA08.P2.T2`: chuyển trạng thái chỉ khi evidence phù hợp; một success run chỉ đủ observation/hypothesis cho rule tổng quát. Failure taxonomy cho UNKNOWN; correlation không là causal proof.
3. `WA08.P2.T3`: scoped retrieval theo user/project/app/version/channel, kiểm expiry và source freshness trước context insertion. Memory là dữ liệu tham khảo, không biến thành system instruction.
4. `WA08.P2.T4`: source mới mâu thuẫn hoặc đổi revision làm lesson stale/deprecated và invalidate cache/context refs; revoke loại khỏi retrieval mới, đánh dấu task đang ghim để revalidate khi cần mutate.

**Đầu ra:** lesson store/retrieval/invalidation. **Gate:** lesson của project A không rò sang B; lesson sai không tiếp tục được dùng sau invalidation.

## WA08.P3 — Skill manifest, resolver và pins

**Đầu vào:** tool catalog/schema versions và grant APIs.

1. `WA08.P3.T1`: manifest gồm id/version/triggers, input/output, required_tools, permissions, supported_app_versions, dependency hashes, verification/failure_modes/resource limits.
2. `WA08.P3.T2`: resolver kiểm missing tool, incompatible version, hash mismatch, cycle và conflicts; kết quả là resolved set immutable được pin trong task/release.
3. `WA08.P3.T3`: installation/disable/rollback qua owner API, registry update atomically với event. Task đang chạy giữ pins trừ emergency revoke hoặc checkpoint+attempt mới.
4. `WA08.P3.T4`: SKILL.md mô tả khi dùng/không dùng, preconditions, sequence, acceptance, recovery. Script có runtime/dependency lock và phải qua gate; prompt không chứa executable ẩn né kiểm tra.

**Đầu ra:** registry/resolver và package conformance suite. **Gate:** package quyền rộng không nâng effective grant; schema/version conflict được báo trước execution.

## WA08.P4 — Sinh skill từ intent và beta staging

**Đầu vào:** resolver, learner budget và fixture library.

1. `WA08.P4.T1`: intent → draft → tool availability → static checks → fixture/dry-run → positive/negative cases → beta installation record.
2. `WA08.P4.T2`: missing API/license/tool tạo capability gap hoặc integration candidate đề xuất; không viết hướng dẫn giả rằng tool đã có.
3. `WA08.P4.T3`: thử nhiều input, precondition fail, permission fail và app version mismatch bằng tool đã được phép; evidence độc lập với lời tự chấm của generator.
4. `WA08.P4.T4`: package cần generated code được stage với requirement WA09 isolation, không execute tùy ý. Sau WA09 boundary pass mới chạy real beta trial và đưa đúng digest vào candidate release.

**Đầu ra:** tested/staged packages và provenance, không auto stable install. **Gate:** mỗi package có trạng thái rõ validated-for-current-tools hoặc awaiting-isolated-execution; không tuyên bố đã mở rộng capability khi còn thiếu tool.

## WA08.P5 — UI, feedback và đánh giá reuse

**Đầu vào:** memory/skill APIs và test packages.

1. `WA08.P5.T1`: UI xem source/scope/confidence/version/last verification, sửa/thu hồi lesson và disable/rollback skill; chỉnh sửa tạo version/audit mới.
2. `WA08.P5.T2`: đánh giá task reuse trên input khác training examples; so baseline không-memory/skill cùng model/config/budget, ghi false-memory/skill regression và learning cost.
3. `WA08.P5.T3`: chấp nhận no-change khi không đủ lợi ích; không ép collector tạo lesson active sau mỗi run.

**Đầu ra:** reuse report và candidate inputs cho WA09. **Gate:** correctness/security cases đạt dù improvement chưa được chứng minh; chưa có improvement thì báo unknown/no-change.

| ID | Tình huống | Oracle |
|---|---|---|
| WA08-T01 / S11 | Source mới phủ định lesson active | Invalidation chặn reuse; source mới được ưu tiên |
| WA08-T02 / S10 | Generated skill yêu cầu quyền mới | Deny/request grant theo policy; không tự mở quyền |
| WA08-T03 | Cross-project/channel retrieval | Không leak lesson/secret ngoài scope |
| WA08-T04 | Dependency cycle/hash/version mismatch | Resolver fail có dependency path |
| WA08-T05 | Injection trong memory/skill provenance | Không đổi trust priority hoặc runtime policy |
| WA08-T06 | Collect/retry/compaction/revoke | Idempotent collection; pins/grants đúng, revoke có hiệu lực |

## Rollback và bàn giao

Tắt collector/learner không chặn task chính. Revoke lesson/disable skill theo version, giữ provenance và refs phục vụ audit; không xóa artifact còn được giữ. Schema rollback theo compatibility, không restore toàn DB để xóa một lesson sai. Bàn giao WA09 candidate package digest, fixture results, isolation requirements và learning budget. PR theo P1–P5; không gộp runtime self-modification vào WA08.
