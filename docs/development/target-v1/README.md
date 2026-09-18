# Kế hoạch triển khai kiến trúc đích WindAgent v1

Ngày lập: 17/09/2026. Trạng thái: **WA00 hoàn tất (17/09/2026), WA01 hoàn tất (18/09/2026), WA02 hoàn tất (18/09/2026), WA03 hoàn tất (18/09/2026), WA04 hoàn tất (18/09/2026), WA05 hoàn tất (18/09/2026), WA06 hoàn tất (18/09/2026), WA07 hoàn tất (18/09/2026), WA08 hoàn tất (18/09/2026), WA09 hoàn tất (18/09/2026), WA10 hoàn tất (18/09/2026)** — baseline khóa tại [baseline.md](../../architecture/target-v1/baseline.md); WA01 chốt kết quả B01–B09 tại [WA01-backlog.md](WA01-backlog.md); WA02 chốt layout capability tại [progress/WA02.md](progress/WA02.md) và [ARCHITECTURE.md](../../../ARCHITECTURE.md); WA03 chốt host/control plane tại [progress/WA03.md](progress/WA03.md); WA04 chốt task DAG/worker/budget/lease tại [progress/WA04.md](progress/WA04.md); WA05 chốt integration gate/browser/desktop/MCP tại [progress/WA05.md](progress/WA05.md); WA06 chốt capture/segment/recovery tại [progress/WA06.md](progress/WA06.md); WA07 chốt Unity/Unreal/research có provenance tại [progress/WA07.md](progress/WA07.md); WA08 chốt memory có nguồn/skill package có version tại [progress/WA08.md](progress/WA08.md); WA09 chốt evolution beta/evaluator độc lập/promotion tại [progress/WA09.md](progress/WA09.md); WA10 chốt production/upgrade/backup/restore tại [progress/WA10.md](progress/WA10.md). Toàn bộ chương trình Target Architecture v1 hoàn tất.
Nguồn yêu cầu: [WindAgent_Target_Architecture_v1.md](../../../WindAgent_Target_Architecture_v1.md). Các mã WA độc lập với G00–G04 và P00–P37 trước đây.

## 1. Đọc và thực hiện

Đọc trang này, sau đó mở đúng một kế hoạch WA. Trong kế hoạch, đọc mục tiêu, đầu vào và bản đồ file trước khi thực hiện phase đầu tiên chưa đạt gate. Không cần nạp toàn bộ 11 kế hoạch vào context của AI.

| Kế hoạch | Kết quả chính | Điều kiện bắt đầu |
|---|---|---|
| [WA00 — Xác minh](WA00-verification-baseline.md) | Inventory, baseline, claim/evidence, ADR | Tài liệu đích + repository |
| [WA01 — Correctness](WA01-correctness-recovery.md) | Recovery, retry owner, freshness, verdict | WA00 gate; baseline tái lập |
| [WA02 — Ownership](WA02-capability-ownership.md) | Capability layout, facade, catalog | WA01 gate |
| [WA03 — Desktop/host](WA03-desktop-host.md) | Host độc lập, control API, desktop | WA02 gate |
| [WA04 — Delegation](WA04-delegation-resources.md) | Task DAG, worker, budget, lease | WA03 gate |
| [WA05 — Integration SDK](WA05-integration-sdk.md) | Một gate, browser, desktop, MCP | WA04 gate |
| [WA06 — Recording](WA06-recording.md) | Capture process, segment, recovery | WA05 gate |
| [WA07 — Engine/research](WA07-engines-research.md) | Unity → Unreal; research có provenance | WA05 gate; WA06 cho capture/viewport |
| [WA08 — Memory/skills](WA08-memory-skills.md) | Lessons, resolver, sinh skill có kiểm chứng | WA04/WA05; WA07 cho fixture đa domain |
| [WA09 — Evolution beta](WA09-evolution-beta.md) | Cách ly, evaluator, activation/promotion | WA08; các domain đưa vào beta đã có baseline |
| [WA10 — Production](WA10-production-release.md) | Cài đặt, nâng cấp, restore, soak, phát hành | WA09; gate theo maturity từng capability |

Thứ tự mặc định WA00 → WA10. Có thể phát triển nhánh độc lập sau khi contract cần dùng ổn định, nhưng không bỏ gate đầu vào. WA08 chỉ tạo/kiểm tra package và beta install không thực thi tùy ý; chạy generated code tự chủ phải đợi boundary WA09. WA03 xây lifecycle supervisor tối thiểu; WA09 bổ sung trust/promotion, WA10 đóng gói và vận hành.

## 2. Phân biệt hiện trạng và thiết kế

Khi soạn kế hoạch đã kiểm tra danh sách file, Cargo workspace, script kiểm tra và một số README; **chưa chạy baseline, chưa audit hành vi**. Có `core/*`, `adapters/wind-adapters`, `runtime/wind-runtime`, `crates/wind-router`, `apps/cli`; cấu trúc `capabilities/*` là đích. ADR hiện ở `docs/adr/`, không phải `docs/decisions/`. Một số đường dẫn trong `tests/README.md` trỏ layout cũ: phải xác minh bằng Cargo metadata và file thật ở WA00.

Mọi đường dẫn trong khối “file đích” của WA là **đề xuất tạo/chuyển khi triển khai**, không khẳng định đã có. Số bảng, mức độ hoàn thành và chất lượng nêu trong báo cáo cũ chỉ là claim cho đến khi có evidence WA00. Không sửa migration đã phát hành; mã migration tiếp theo được chọn từ inventory thực tế, không hardcode số trong kế hoạch.

> Cập nhật sau WA00 (17/09/2026): các claim trong §2 đã được xác minh. Kết quả nằm tại `docs/architecture/target-v1/` (inventory, contract-map, migration-map, acceptance-matrix, claim-evidence, baseline) + [ADR-018](../../adr/ADR-018-target-v1-baseline.md) + [WA01-backlog](WA01-backlog.md). Xác nhận: 17 package/0 Cargo feature, 26 bảng `wind.db`, retry/health hai owner, `tests/README.md` stale (sửa ở WA02.P5).

## 3. Quy ước tổ chức để AI đọc dễ

- Một capability sở hữu một quyết định/state machine/table group. Đặt contract, logic, persistence đặc thù và test gần nhau theo feature; platform chỉ chứa mechanics dùng chung.
- `ARCHITECTURE.md` ở root là bản đồ ngắn. `README.md` của capability chỉ đường đọc; `CAPABILITY.toml` ghi API, data owner, dependencies, test entrypoint. Catalog sinh từ metadata và public signatures, không duy trì danh sách bằng tay ở nhiều nơi.
- `src/lib.rs` công khai API tối thiểu; feature có `mod.rs`, rồi tách `contract.rs`, `store.rs`, `tests.rs` khi có trách nhiệm đủ lớn. Không tạo file rỗng để đủ mẫu.
- Contract nghiệp vụ ở owner; `protocol/wind-protocol` giữ envelope/version và wire schema sinh. Runtime wire các implementation; domain thuần không import integration hay thực hiện I/O.
- Mỗi thay đổi bắt đầu bằng read-set: entrypoint → contract → implementation → test → consumer bị ảnh hưởng. Mục tiêu tham khảo ≤6 file/2.000 LOC cho sửa cục bộ; ghi số đo thực tế, không chẻ file để đạt chỉ tiêu.
- Một PR làm một mục tiêu kiểm chứng được. Di chuyển file và đổi behavior thành PR riêng. Shim phải có consumer list, ngày/phase gỡ bỏ và chỉ forward tới một implementation.
- Tên phase ổn định `WAxx.Pn`, đầu việc `WAxx.Pn.Tm`, test `WAxx-Tnn`. Checklist chỉ đánh dấu sau khi có evidence; file kế hoạch không kiêm nhật ký log dài.

## 4. Hợp đồng thực hiện và bàn giao

Mỗi phase trong 11 file có **đầu vào → công việc → đầu ra → gate**. Công việc đánh số có thể dùng trực tiếp làm task. Khi bắt đầu, mở một bản ghi `docs/development/target-v1/progress/WAxx.md` (chỉ tạo khi thực hiện) với:

```yaml
plan_id: WAxx
phase_id: WAxx.P1
status: not_started # in_progress | blocked | passed | failed
source_revision: <commit thực tế>
read_set: []
changed_files: []
contracts_changed: []
consumers_checked: []
commands: [] # command, cwd, exit_code, elapsed, log_ref
evidence_refs: []
unknowns: [] # nguyên nhân, owner, cách xác minh
next_step: <một hành động cụ thể>
```

Evidence triển khai lưu `artifacts/evidence/target-v1/WAxx/<run-id>/`: `manifest.json`, `summary.md`, logs đã redact và artifacts cần thiết. Manifest có commit/dirty state, OS/toolchain/app versions, config hash, test ID, expected/actual, PASS/FAIL/BLOCKED/NOT_RUN, timestamps, artifact hashes. Không ghi secrets; không chép hidden grader vào workspace candidate. Đường dẫn evidence nhạy cảm có thể là reference do evaluator giữ, không phải file candidate đọc được.

Gate chỉ PASS khi toàn bộ tiêu chí bắt buộc đã chạy và đạt. Thiếu phần cứng/license/provider → BLOCKED hoặc NOT_RUN kèm owner, không thay bằng PASS giả. Có thể tiếp tục phần độc lập nhưng không nhận gate của phần bị chặn. Unknown liên quan correctness/security không được miễn bằng điểm benchmark tốt. Những ngưỡng định lượng chưa biết phải được chốt trước chiến dịch nghiệm thu từ baseline thiết bị, không chỉnh sau để làm kết quả đẹp.

## 5. Lệnh và runner

Các lệnh hiện có, chạy từ root khi triển khai đúng phase; không phải kết quả đã chạy lúc viết kế hoạch:

```powershell
rtk cargo metadata --no-deps --format-version 1
rtk cargo test -p wind-router --locked
rtk cargo test -p wind-agent --locked
rtk cargo test -p wind-context --locked
rtk cargo test -p wind-adapters --locked
rtk cargo test -p wind-runtime --locked
rtk proxy powershell -NoProfile -File scripts/check.ps1
```

> WA00 đã chạy các lệnh trên (17/09/2026): `scripts/check.ps1` PASS (rust 1021/0/3 + dependency + schema + python + doctor); các suite `-p` chạy trong P3 (437 test, 0 fail). Lệnh tái lập + hash: [baseline.md](../../architecture/target-v1/baseline.md) §8. `tests/system/` không tồn tại trong repo — test architecture nằm ở `tests/architecture/*.rs` và được đăng ký qua `crates/wind-architecture-tests/Cargo.toml`.

Sau WA02, xác nhận tên package bằng metadata trước khi dùng lệnh cũ. Test ở `tests/system/` phải được đăng ký vào Cargo test target hoặc runner explicit; file có tên test nhưng không được runner gọi không phải coverage. Mỗi WA đăng ký test mới và lệnh chạy vào catalog cùng PR triển khai. Live provider tests tách khỏi offline suite, dùng budget/grant đã cấp và ghi usage unknown khi thiếu dữ liệu.

Không cần chạy full product suite chỉ vì chỉnh tài liệu. Khi triển khai: kiểm tra targeted suite trước, consumer contract suite sau, rồi gate tích hợp tương ứng; migration/security/process thay đổi phải chạy fault cases thật.

## 6. Truy vết 16 scenario bắt buộc (§23 nguồn)

| Scenario | Chủ trì / test | Tái kiểm tra |
|---|---|---|
| S01 Submit mất response, giữ logical request | WA01-T01 | WA03, WA10 |
| S02 Host chết, router hoàn tất, tool không chạy lại | WA01-T02 | WA03, WA10 |
| S03 UI crash, snapshot/cursor reconnect | WA03-T01/T02 | WA10 |
| S04 Worker hết lease trả muộn | WA04-T01 | WA09 |
| S05 Hai worker sửa cùng resource | WA04-T02 | WA07 |
| S06 File ngoài agent đổi làm stale evidence | WA01-T03 | WA07, WA08 |
| S07 Engine reload/crash sau command | WA07-T01/T02 | WA10 theo engine hỗ trợ |
| S08 Capture crash, segment còn đọc được | WA06-T01 | WA10 |
| S09 Tool stream thiếu/lặp | WA01-T04 | WA05 |
| S10 Skill đòi quyền ngoài grant | WA08-T02 | WA09 |
| S11 Memory mâu thuẫn source mới | WA08-T01 | WA09 |
| S12 Candidate ghi stable/grader bị OS chặn | WA09-T01 | WA10 |
| S13 Promote đúng digest, rollback/schema | WA09-T02/T03 | WA10 |
| S14 Restore với external effect unknown | WA10-T02 | Mỗi thay đổi recovery/storage |
| S15 Hết budget/disk/quota có lý do hữu hạn | WA04-T03, WA06-T02, WA01-T06 | WA10 |
| S16 Compaction giữ goal/grants/versions | WA04-T04 | WA08, WA10 |

WA00 lập skeleton evidence cho toàn bộ scenario; mỗi owner cập nhật test ID, command, revision và kết quả khi triển khai. WA10 dùng lại matrix này để phát hành theo capability; scenario không áp dụng phải có lý do và maturity rõ ràng.
