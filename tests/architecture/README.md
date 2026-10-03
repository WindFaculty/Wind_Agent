# Architecture guardrails (P01)

Bộ test kiến trúc của Core V2. Tám suite nằm tại thư mục này (đúng vị trí target
`tests/architecture/`) và được đăng ký làm integration-test của crate dev-only
`tests/architecture/crates/wind-architecture-tests`, nên `cargo test --workspace`
chạy chúng.

| Suite | Kiểm tra | Nguồn rule |
|---|---|---|
| `dependency_direction.rs` | policy per-crate trên `cargo metadata` + debt allowlist | `apps/cli/src/deps.rs` `POLICIES` (38 entry) |
| `forbidden_imports.rs` | source scan: SQLite/HTTP/Win32/clap chỉ ở owner hợp lệ | `tests/architecture/forbidden_imports.rs` `RULES` |
| `cyclic_dependencies.rs` | không vòng lặp crate; fixture cycle tổng hợp phải bị phát hiện | `apps/cli/src/deps.rs` `detect_cycles` |
| `file_size.rs` | `>1000` FAIL, `701–1000` warning, `401–700` review, `<=400` healthy | `architecture-debt.toml` (mục file-size) |
| `module_boundaries.rs` | cấm tên module phổ thông (`service`, `manager`, `helper`, `utils`, `common`, `misc`, `types`); `domain/`+`ports/` không import outer layer | `architecture-debt.toml` (mục module boundary) |
| `public_surface.rs` | không glob re-export cross-crate; không rò infra type ra `pub` | `architecture-debt.toml` (mục public surface) |
| `ai_navigation.rs` | routing table của capability + target resolve + budget P14 | `docs/architecture/ai-navigation.md`; `MIN_ROUTING_TARGETS = 150` |
| `wiring.rs` | crate có vào release mà không member nào gọi ở production thì phải khai `[[wiring_debt]]` | `architecture-debt.toml` (mục wiring) |

## Debt allowlist

Allowlist nằm ở **repository root**: `architecture-debt.toml` (schema version `1`;
mỗi entry cần `reason` + `remove_by_phase`, phase trong `P00`–`P15`; contract có
test tại `apps/cli/tests/dependency_rules.rs`). Vi phạm mới fail ngay; entry không
còn vi phạm (stale) cũng fail để buộc dọn allowlist. Từ P13 bốn mục dependency /
forbidden import / module boundary / public surface rỗng; mục file-size (5 entry)
và wiring (13 entry) có chủ ý giữ lại.

`remove_by_phase` là **deadline danh nghĩa, không có machine-check**: schema chỉ
validate nó là chuỗi khác rỗng có dạng `P00`–`P15`
(`apps/cli/src/deps/debt.rs:183-193`), không test nào so nó với trạng thái hiện
tại. Text `reason` mới là hạn thật.

## Chạy

```powershell
cargo test --workspace                          # gồm toàn bộ suite
cargo test -p wind-architecture-tests --no-fail-fast   # chỉ architecture guardrails
cargo test -p wind-architecture-tests file_size -- --nocapture   # xem warning 701-1000 LOC
cargo test -p wind-architecture-tests --test ai_navigation -- --nocapture  # bảng budget P14
cargo run -p wind-cli -- deps check --debt architecture-debt.toml
powershell -File scripts/check-deps.ps1 -SelfTest
```

## P14 AI navigation acceptance

`ai_navigation.rs` là gate nghiệm thu P14 (không đo behavior runtime). Nó
kiểm tra 5 nhóm:

1. 14 capability root (hằng `CAPABILITY_DOCS`) có cả `README.md` (bảng
   `IF YOU NEED TO CHANGE`) và `ARCHITECTURE.md` (authority + invariants);
2. mọi routing target trong 16 tài liệu routing + `docs/architecture/ai-navigation.md`
   resolve thật — 481 target, ngưỡng `MIN_ROUTING_TARGETS = 150`;
3. 9 acceptance case nằm trong budget: primary capability `<=1`, supporting `<=2`,
   top-level area `<=3`, primary file `<=6`, context `<=2000 LOC`;
4. mỗi case route được từ README của capability tới đúng file;
5. case 1 (`agent-no-terminate`) không cần model adapter/SQLite/runtime
   composition — cả trong navigation set lẫn `agent/wind-agent/Cargo.toml`.

Bảng đo chi tiết nằm ở [ai-navigation.md](../../docs/architecture/ai-navigation.md) §4.

## Fixtures DEP-002

`metadata.valid.json` / `metadata.violation.json` là `cargo metadata` tổng hợp để
chứng minh checker từ chối forbidden edge/external mà không cần chạm workspace
thật. Fixture violation phải fail ngay cả khi có debt allowlist (self-test trong
`scripts/check-deps.ps1` và job CI `ci-dependency`).
