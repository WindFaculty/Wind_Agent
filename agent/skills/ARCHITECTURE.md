# skills — authority and invariants

## Authority

Capability owner: `skills` → `wind-skills` (`agent/skills/CAPABILITY.toml`).

- **Không sở hữu bảng nào.** `owned_tables = []` trong `CAPABILITY.toml:8` là con
  số thật: `migrations/sqlite/*.sql` (10 file, `0001`–`0010`) không có
  `CREATE TABLE` nào mang tiền tố `skill`. Toàn bộ trạng thái registry nằm
  trong RAM trên struct `SkillRegistry`
  (`wind-skills/src/registry/mod.rs:97`) và mất khi tiến trình thoát — chưa có
  lớp persistence nào đọc/ghi nó. Đừng viết "schema của skills" vào tài liệu.
- Bốn state machine, tên là tên type thật trong source (khớp `CAPABILITY.toml:14-19`):
  `TrustLevel` (`src/manifest/provenance.rs:11`), `InstallationStatus`
  (`src/registry/mod.rs:37`), `RegistryEventKind` (`src/registry/mod.rs:47`),
  `StagingStatus` (`src/generation/mod.rs:22`).

## Trạng thái wiring (đọc trước khi tin phần "pinned in a task/release")

Đo bằng grep trên toàn repo, 2026-09-28:

| Câu trong tài liệu | Thực tế |
|---|---|
| "được pin trong task/release" | **Không có chỗ nào pin.** `TaskView` (`runtime/wind-runtime/src/control/contract.rs:58`) không có trường skill nào. `ReleaseManifest` (`apps/supervisor/src/releases.rs:27`) cũng không. Chỉ `CandidateManifest.skill_pins: Vec<String>` (`agent/evolution/wind-evolution/src/candidates.rs:147`) — và nó chỉ kiểm tra chuỗi không rỗng (`candidates.rs:197-204`), **không** parse `id@version#digest`, **không** đối chiếu `ResolvedSet`. Ngoài test, nó luôn rỗng. |
| "chạy trong turn execution path" | **Không.** `grep -ri skill agent/wind-agent/src/ agent/context/wind-context/src/` → 0 hit trên 117 file `.rs`. |
| Điểm vào duy nhất từ production | `runtime/wind-runtime/src/evolution/skills.rs:15` — chỉ dùng `wind_skills::manifest::*` để **sinh candidate**, không gọi registry/resolver. |
| Manifest có mang prompt/instruction không? | **Không.** `SkillManifest` (`src/manifest/mod.rs:96-118`) không có trường instruction. Nên "nối skill vào context" hiện chưa có gì để nối — xem mục dưới. |

Hệ quả: `registry`, `resolver`, `generation` là **contract đã kiểm chứng bằng
test, chưa có production call site**. Đọc `src/` để hiểu *ý định*; đừng suy ra
*hành vi đang chạy*.

## Invariants

1. *(immutability: enforced by the type. pinning: NOT WIRED)* A resolved set is
   immutable once produced — `ResolvedSet` keeps `pins`/`order`/`digest` private
   and exposes only `&`-accessors (`src/resolver/mod.rs:100-129`), so there is no
   mutator. The pin format is `id@version#digest`, but **nothing stores it**: see
   "Trạng thái wiring" above.
2. Resolution fails closed with the dependency path on a missing tool, an
   incompatible version, a hash mismatch, a dependency cycle or an
   exclusive-tool conflict.
3. Installation, disable and rollback are atomic with their registry event; a
   downgrade must go through rollback.
4. *(NOT WIRED — this is the intended contract, not observed behaviour)*
   `SkillRegistry::effective_pins` (`src/registry/mod.rs:421`) implements the
   revoke half: a pin whose id is revoked is dropped, the rest survive. No task
   holds a pin set today, and no checkpoint-and-retry path reads this — treat
   this as the rule a future caller must uphold, not as a running guarantee.
5. A skill never widens an effective grant. A new permission is denied or sent
   for an explicit user grant; the generator cannot approve it.
6. A generated package with executable code is staged as
   `AWAITING_ISOLATED_EXECUTION` and is not run on the host; running it waits
   for the WA09 isolation boundary.
7. A missing tool is a capability gap or an integration-candidate proposal, not
   a fabricated instruction.
8. Provenance can lower trust but never raise it; injection text in notes is
   detected and never changes runtime policy.

## Boundaries

- `wind-skills` depends on `wind-kernel` and `wind-security`; it performs no
  filesystem or package I/O itself.
- Integration hosts and the runtime compose the gate; the resolver never
  executes a skill.
