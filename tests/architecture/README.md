# Architecture guardrails (P01)

Bộ test kiến trúc của Core V2. Bảy suite nằm tại thư mục này (đúng vị trí target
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
| `ai_navigation.rs` | P14 acceptance: routing table + target resolve + budget per case | `wind_agnet_v2.md` P14; `docs/architecture/ai-navigation.md` |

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
cargo test -p wind-architecture-tests --test ai_navigation -- --nocapture  # bảng budget P14
cargo run -p wind-cli -- deps check --debt architecture-debt.toml
powershell -File scripts/check-deps.ps1 -SelfTest
```

## P14 AI navigation acceptance

`ai_navigation.rs` là gate nghiệm thu P14 (không đo behavior runtime). Nó
kiểm tra 5 nhóm:

1. mọi capability có `README.md` (routing table) + `ARCHITECTURE.md`;
2. mọi routing target trong 14 tài liệu routing (12 capability + fixtures +
   `docs/architecture/ai-navigation.md`) resolve thật — hiện 243 target;
3. 8 acceptance case (gồm P14 test case 1–4) nằm trong budget: primary
   capability `<=1`, supporting `<=2`, top-level area `<=3`, primary file
   `<=6`, context `<=2000 LOC`;
4. mỗi case route được từ README của capability tới đúng file;
5. case 1 (`agent-no-terminate`) không cần model adapter/SQLite/runtime
   composition — cả trong navigation set lẫn `wind-agent/Cargo.toml`.

Bảng đo chi tiết nằm ở `docs/architecture/ai-navigation.md` §4.

## Fixtures DEP-002

`metadata.valid.json` / `metadata.violation.json` là `cargo metadata` tổng hợp để
chứng minh checker từ chối forbidden edge/external mà không cần chạm workspace
thật. Fixture violation phải fail ngay cả khi có debt allowlist (self-test trong
`scripts/check-deps.ps1` và job `ci-dependency`).
