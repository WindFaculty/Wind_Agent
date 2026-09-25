# skills — versioned skill packages

Skill manifests, a dependency/version/hash resolver, an atomic install registry
and intent-to-skill generation with isolated-execution staging. A skill is a
package, not an authority.

See `ARCHITECTURE.md` for authority and invariants, and
`agent/skills/CAPABILITY.toml` for the API, data owner and dependencies.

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
| Acceptance gates WA08-T02/T04/T05 | `tests/system/memory_skills/gates.rs` |

## Chạy test

```text
cargo test -p wind-skills --locked
```
