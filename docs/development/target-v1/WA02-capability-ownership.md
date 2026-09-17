# WA02 — Gom mã theo capability và ownership

Trạng thái: **PLANNED**. Nguồn: kiến trúc đích §2, §4–5, §21.
Đọc trước: [quy ước](README.md), [WA01](WA01-correctness-recovery.md). Tiếp theo: [WA03](WA03-desktop-host.md).

## Mục tiêu và đầu vào

Chuyển layout để AI tìm được owner, contract, logic và test trong một vùng nhỏ, giữ behavior baseline WA01. Không tạo mega-crate mới thay `wind-adapters`; cũng không bắt buộc mỗi thư mục thành crate. Gate đầu vào: WA01 pass và migration-map đã xác minh callers.

> **Đầu vào từ WA00 (17/09/2026)**: batch đã chốt tại [migration-map.md §4](../../architecture/target-v1/migration-map.md) (B1 kernel/platform + services/router; B2 workspace/security; B3 intelligence/execution; B4 agent + catalog) kèm spike SP-A..SP-E. Owner/stores/channel boundaries khóa ở [ADR-018](../../adr/ADR-018-target-v1-baseline.md). `tests/README.md` stale đã xác nhận (sửa ở WA02.P5); `wind-adapters` là god-package 948 graph nodes/28 test target — cắt theo lát capability, không di chuyển nguyên khối.

## Bản đồ di chuyển dự kiến

| Nguồn hiện tại | Đích | Trách nhiệm |
|---|---|---|
| `core/agent/wind-agent`, `core/session/wind-session` | `capabilities/agent/` | Session/task/attempt/orchestration |
| `core/context/wind-context`, `core/intelligence/wind-code-intelligence`, intelligence adapters | `capabilities/intelligence/` | Index/retrieval/context/planning proposals |
| `core/tooling/wind-tooling`, tool pipeline, verification orchestration | `capabilities/execution/` | Operation/effect/verification |
| `core/workspace/wind-workspace`, artifact adapters | `capabilities/workspace/` | Resource identity, checkpoint, artifact |
| `core/security/wind-security`, policy adapters | `capabilities/security/` | Grants/policy/approval |
| `core/model/wind-model`, `crates/wind-router`, provider adapters | `services/router/` | Contract/client/server/providers |
| `core/kernel/wind-kernel` | `kernel/wind-kernel/` | Primitives tối thiểu |
| `platform/wind-platform`, SQLite/observability mechanics | `platform/{windows,storage,observability}/` | Hạ tầng dùng chung |

`runtime/wind-runtime`, `apps/cli`, `protocol/wind-protocol` giữ vai trò đích. Tên package có thể giữ trong bước move để giảm churn. Consumer port ở consumer hoặc contract owner; không chuyển `ModelPort`/DTO theo tên một cách máy móc.

## WA02.P1 — Khóa boundary và batch migration

**Đầu vào:** migration-map và dependency graph WA00, contracts WA01.

1. `WA02.P1.T1`: với mỗi state machine/table/API xác định đúng một owner, read consumers, write authority và transaction boundary. Agent giữ task terminal transition; execution cung cấp verification result có evidence.
2. `WA02.P1.T2`: chốt kernel minimal; protocol chỉ envelope/wire schemas; SQLite coordinator ở platform, transaction business intent ở owner use case.
3. `WA02.P1.T3`: tạo batch từ dependency thấp lên cao; kiểm dependency cycle trước khi move. Với cycle, dùng consumer-owned port/DI, không đưa business logic vào kernel để né lỗi.
4. `WA02.P1.T4`: định nghĩa CAPABILITY.toml schema, catalog generator inputs và shim registry với hạn gỡ không muộn hơn gate WA02 trừ exception có phase cụ thể.

**Đầu ra:** ADR boundaries, batch ledger, metadata schema. **Gate:** mọi batch có tests/consumers/rollback và không tạo hai write owners.

## WA02.P2 — Di chuyển nền tảng và router

**Đầu vào:** P1; baseline build sạch.

1. `WA02.P2.T1`: move kernel/platform mechanics theo batch, cập nhật Cargo paths/CI/scripts và giữ public signatures.
2. `WA02.P2.T2`: router tổ chức `contracts/`, `client/`, `server/` và providers gần server theo nhu cầu crate thật. UI/host chỉ kéo contract/client; server có composition root riêng.
3. `WA02.P2.T3`: gom provider health/quota/retry authority về router theo WA01, dùng forwarding shim cho imports cũ; không sao chép policy implementation.
4. `WA02.P2.T4`: kiểm metadata/dependency và router recovery tests sau từng batch. Tách bất kỳ behavior fix phát hiện mới thành PR riêng.

**Đầu ra:** low-level layout và client nhẹ. **Gate:** no server/provider transitive dependency vào UI-facing client; request/effect baseline không đổi.

## WA02.P3 — Di chuyển capabilities theo feature

**Đầu vào:** P2 và batch ledger.

1. `WA02.P3.T1`: chuyển workspace/security, sau đó intelligence/execution, rồi agent; điều chỉnh thứ tự nếu graph thực tế yêu cầu. Mỗi batch kèm domain, adapter đặc thù, test và docs.
2. `WA02.P3.T2`: đưa store implementations nghiệp vụ về owner; dùng transaction coordinator chung để giữ atomic mutation/outbox, không mở DB riêng cho mỗi capability.
3. `WA02.P3.T3`: gom feature thành `src/<feature>/`; entrypoint giải thích input/output/invariants. Với file lớn, tách theo trách nhiệm/churn, không theo hạn LOC cứng.
4. `WA02.P3.T4`: cập nhật runtime wiring, CLI imports, fixture runners và source references. Shim forward cùng implementation, có test chứng minh old/new path cùng semantics.

**Đầu ra:** capability directories hoạt động. **Gate:** baseline và WA01 cases pass từng batch; source IDs, database schema semantics và command behavior không đổi do move.

## WA02.P4 — Catalog và navigation cho AI

**Đầu vào:** owners/file paths cuối P3.

1. `WA02.P4.T1`: tạo root `ARCHITECTURE.md`, README/CAPABILITY.toml từng owner. Metadata gồm id, root, public entrypoints, owned tables/state machines, dependencies, test commands.
2. `WA02.P4.T2`: thêm generator dự kiến `scripts/generate-capability-catalog.py` xuất `docs/architecture/capability-catalog.json`; thứ tự ổn định, không timestamp gây drift vô ích.
3. `WA02.P4.T3`: CI xác minh path/symbol refs, ownership trùng, dependency cấm, cycle, generated drift. Public signature parser cần chỉ rõ giới hạn macro/cfg và fallback, không tuyên bố coverage tuyệt đối.
4. `WA02.P4.T4`: thử ba task sửa thật: local logic, contract change, cross-capability recovery. Ghi read-set/LOC/navigation time; review ngoại lệ >6 file/2.000 LOC theo nguyên nhân.

**Đầu ra:** bản đồ đọc và catalog có kiểm tra. **Gate:** từ mô tả task tìm được owner/test mà không quét toàn repo; CI bắt manifest tham chiếu file đã xóa.

## WA02.P5 — Gỡ legacy và đóng migration

**Đầu vào:** tất cả consumers đã chuyển.

1. `WA02.P5.T1`: xác nhận zero active consumer từng shim bằng metadata/search/contract tests; gỡ theo batch, không xóa `wind-adapters` trước phần cuối chuyển xong.
2. `WA02.P5.T2`: chuyển ADR từ `docs/adr/` sang `docs/decisions/` trong PR tài liệu riêng nếu áp dụng đích; cập nhật links/catalog và giữ ID ADR-017 ổn định.
3. `WA02.P5.T3`: chạy aggregate baseline, dependency rules, schema drift, navigation review; cập nhật migration ledger và plan read-sets.

**Đầu ra:** layout đích, legacy exception list rỗng hoặc có deadline rõ. **Gate:** một implementation/owner cho mỗi responsibility; consumer cũ không bị bỏ quên.

## Kiểm thử và gate WA02

| ID | Tình huống | Oracle |
|---|---|---|
| WA02-T01 | Chạy baseline/WA01 sau move | Contract, IDs, terminal/effect semantics giữ nguyên |
| WA02-T02 | Cố import integration từ domain/kernel | Dependency gate fail có owner/file rõ |
| WA02-T03 | Metadata stale/duplicate table owner | Catalog check fail; generation deterministic |
| WA02-T04 | Ba task navigation | Có read-set thực đo và review chi phí điều hướng |
| WA02-T05 | Gỡ shim | Không active consumer; old compatibility tests còn đạt theo support policy |

## Rollback và bàn giao

Move-only PR có thể revert cùng Cargo paths và docs, không rollback dữ liệu vì phase không chủ đích đổi schema. Đừng revert đè thay đổi người khác; nếu branch đã tiến hóa, dùng forward fix. Bàn giao WA03 catalog, API facade, paths mới và scripts đã cập nhật. Không nhận WA02 pass chỉ vì đổi tên thư mục thành công.
