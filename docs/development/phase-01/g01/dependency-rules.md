# G01 — Dependency Rules

Trạng thái: machine-enforced tại G01. Nguồn: [dependency model](../../../13-dependency-model.md), [ADR-001](../../../adr/ADR-001-authority-and-dependency.md), [g01-foundation-and-ci.md](../g01-foundation-and-ci.md) §3.1.

## 1. Đồ thị G01

```text
wind-domain          (IDs, errors, value objects; no I/O)
     ▲
wind-contracts       (envelopes, DTOs, ports, schema generation)
     ▲
     ├── wind-config        (load/merge/validate/effective)
     ├── wind-observability (logging, correlation, redaction)
     └── wind-app           (composition root + lifecycle)
             ▲
          wind-cli         (chỉ vào qua facade wind-app; contracts/domain cho types)
```

## 2. Allowlist chính thức

| Package | Được phép phụ thuộc nội bộ | External cho phép |
|---|---|---|
| `wind-domain` | — | `serde`, `serde_json`, `thiserror`, `time` |
| `wind-contracts` | `wind-domain` | `serde`, `serde_json`, `thiserror`, `tempfile` (feature `fixtures`) |
| `wind-config` | `wind-domain`, `wind-contracts` | `serde`, `serde_json`, `toml` |
| `wind-observability` | `wind-domain` | `serde`, `serde_json`, `thiserror`, `tracing`, `tracing-subscriber` |
| `wind-app` | `wind-domain`, `wind-contracts`, `wind-config`, `wind-observability` | `serde`, `serde_json`, `thiserror`, `tracing` |
| `wind-cli` | `wind-domain`, `wind-contracts`, `wind-app` | `clap`, `serde`, `serde_json` |

Cấm trong toàn bộ foundation graph: `rusqlite`, `sqlx`, `reqwest`, `tokio`, `hyper`, `axum`, `tauri`, `ureq` (thêm cùng owner khi G02+ hợp nhất ADR).

## 3. Enforcement

Ba lớp:

1. **CLI checker** `wind deps check` (nguồn: `docs/13-dependency-model.md`):
   - đọc `cargo metadata --format-version 1 --no-deps`;
   - edge `wind-* -> wind-*` ngoài allowlist → `ForbiddenEdge`;
   - external crate cấm → `ForbiddenExternal`;
   - package `wind-*` chưa có policy → `MissingPolicy`;
   - phát hiện cycle qua DFS.
2. **Architecture tests** trong từng crate (chạy cùng `cargo test --workspace`):
   - `crates/wind-domain/tests/infrastructure_independence.rs` (DEP-001/DOMAIN-004);
   - `crates/wind-contracts/tests/dependency_rules.rs`;
   - `crates/wind-app/tests/dependency_rules.rs`;
   - `apps/cli/tests/dependency_rules.rs` — chặn CLI bypass facade (`wind_config::`, `wind_observability::`, storage/provider).
3. **CI job** `ci-dependency` chạy checker thật + fixture vi phạm (DEP-002).

## 4. Fixture vi phạm (DEP-002)

`tests/architecture/metadata.violation.json` mô phỏng:

```text
wind-domain -> rusqlite          (forbidden external)
wind-contracts -> wind-storage   (forbidden internal edge)
wind-cli -> rusqlite             (forbidden external)
```

`scripts/check-deps.ps1 -SelfTest` yêu cầu checker **phải fail** với fixture này; nếu checker pass → self-test fail.

## 5. Quy tắc cập nhật

- Crate mới: thêm policy vào `apps/cli/src/deps.rs` + dependency-rules test tương ứng trước khi merge.
- Nới allowlist cho một phase phải kèm ADR/ghi chú lý do và test chứng minh đường phụ thuộc mới.
- Dev-dependency không được trở thành đường đưa capability I/O vào public API của domain/contracts.
