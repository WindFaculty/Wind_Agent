# Architecture guardrails (P01)

Bộ test kiến trúc của Core V2. Sáu suite nằm tại thư mục này (đúng vị trí target
`tests/architecture/`) và được đăng ký làm integration-test của crate dev-only
`crates/wind-architecture-tests`, nên `cargo test --workspace` chạy chúng.

| Suite | Kiểm tra | Nguồn rule |
|---|---|---|
| `dependency_direction.rs` | policy per-crate trên `cargo metadata` + debt allowlist | `apps/cli/src/deps.rs` `POLICIES` |
| `forbidden_imports.rs` | source scan: SQLite/HTTP/Win32/clap chỉ ở owner hợp lệ | `wind_agnet_v2.md` P01/P06/P09/P10 |
| `cyclic_dependencies.rs` | không vòng lặp crate; fixture cycle tổng hợp phải bị phát hiện | target §40 |
| `file_size.rs` | `>1000` FAIL, `701–1000` warning, baseline là trần, entry cũ phải xoá | target §28 |
| `module_boundaries.rs` | cấm `service.rs`/`types.rs`/...; `domain/`+`ports/` không import outer layer | report §5.18/§5.27 |
| `public_surface.rs` | không glob re-export cross-crate; không rò infra type ra `pub` | target §30/§31 |

## Debt allowlist

Mọi vi phạm đã tồn tại từ trước P01 nằm trong `architecture-debt.toml` (mỗi entry
có `reason` + `remove_by_phase`). Vi phạm mới fail ngay; entry không còn vi phạm
(stale) cũng fail để buộc dọn allowlist. P13 DONE: allowlist = 0 (file rỗng).

Loader từ chối schema khác version `1`, `reason` rỗng, thiếu `remove_by_phase`,
hoặc phase ngoài `P00`–`P15`; contract này có test tại `apps/cli/tests/dependency_rules.rs`.

## Chạy

```powershell
cargo test --workspace                          # gồm toàn bộ suite
cargo test -p wind-architecture-tests           # chỉ architecture guardrails
cargo test -p wind-architecture-tests file_size -- --nocapture   # xem warning 701-1000 LOC
cargo run -p wind-cli -- deps check --debt architecture-debt.toml
powershell -File scripts/check-deps.ps1 -SelfTest
```

## Fixtures DEP-002

`metadata.valid.json` / `metadata.violation.json` là `cargo metadata` tổng hợp để
chứng minh checker từ chối forbidden edge/external mà không cần chạm workspace
thật. Fixture violation phải fail ngay cả khi có debt allowlist (self-test trong
`scripts/check-deps.ps1` và job `ci-dependency`).
