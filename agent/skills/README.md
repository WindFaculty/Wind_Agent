# skills — versioned skill packages

Skill manifests, a dependency/version/hash resolver, an atomic install registry
and intent-to-skill generation with isolated-execution staging. A skill is a
package, not an authority.

See `ARCHITECTURE.md` for authority and invariants, and
`agent/skills/CAPABILITY.toml` for the API, data owner and dependencies.

## Trạng thái chạy thật (đo bằng grep, 2026-09-28)

Capability này **chưa có production call site cho registry hay resolver** — tức
là phần quản lý vòng đời package. Đừng đọc `src/` rồi suy ra sản phẩm đang nạp
skill vào context:

- `grep -ri skill agent/wind-agent/src/ agent/context/wind-context/src/` → **0 hit**
  trên 117 file `.rs`. Turn execution path không biết skill tồn tại.
- Điểm vào duy nhất từ production là
  `runtime/wind-runtime/src/evolution/skills.rs:15`, và nó chỉ dùng
  `wind_skills::manifest::*` để **sinh candidate** — không gọi registry, không
  gọi resolver.
- "Registry" ở đây là struct trong RAM, **không phải bảng database**:
  `migrations/sqlite/*.sql` không có bảng nào cho skill, nên mọi
  install/rollback/revoke mất khi tiến trình thoát.
- `SkillManifest` không có trường instruction/prompt, nên chuyện "đưa skill vào
  context" hiện chưa diễn đạt được.

Chi tiết và bảng bằng chứng: `ARCHITECTURE.md` mục "Trạng thái wiring".

## IF YOU NEED TO CHANGE

| IF YOU NEED TO CHANGE | GO TO |
|---|---|
| Manifest fields, schemas, version checks | `src/manifest/mod.rs` |
| Provenance and trust | `src/manifest/provenance.rs` |
| Dependency resolution / cycle/hash/version errors | `src/resolver/mod.rs` |
| Install/disable/rollback/revoke and events | `src/registry/mod.rs` |
| Intent-to-skill generation and staging | `src/generation/mod.rs` |
| Error taxonomy của crate | `src/error.rs` |
| Builtin package `repo-tour` | `agent/skills/builtin/repo-tour/1.0.0/` |
| Acceptance gates WA08-T02/T04/T05 | `tests/system/memory_skills/gates.rs` (repo root, không phải crate-relative) |

## Chạy test

```text
cargo test -p wind-skills --locked
cargo test -p wind-runtime --features system-gates --test memory_skills_gates --locked
```

Lệnh thứ hai **bắt buộc** phải có `--features system-gates`: mọi `[[test]]` của
`wind-runtime` đều mang `required-features = ["system-gates"]`, nên thiếu nó
cargo báo lỗi `target requires the features` chứ không chạy.
