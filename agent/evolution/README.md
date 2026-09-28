# evolution — controlled self-evolution in a beta zone

Candidate bundles, experiments against a baseline, health-checked beta
activation with crash-loop rollback, and capability/integration proposals. A
candidate is a proposal plus evidence, never an authority.

See `ARCHITECTURE.md` for authority and invariants, and
`agent/evolution/CAPABILITY.toml` for the API, data owner and
dependencies.

## IF YOU NEED TO CHANGE

| IF YOU NEED TO CHANGE | GO TO |
|---|---|
| Candidate manifest fields, digest, lifecycle state machine (`CandidateState`) | `src/candidates.rs` |
| Hypothesis, experiment plan, budget reservation, baseline comparison (`ComparisonVerdict`) | `src/experiments.rs` |
| Beta activation, health checks, crash-loop detection, rollback (`HealthStatus`) | `src/activation.rs` |
| Capability gap / integration candidate / runtime fix proposals (`ProposalStatus`) | `src/proposals.rs` |
| Candidate hashing | `src/digest.rs` |
| Error taxonomy của crate | `src/error.rs` |
| Acceptance gates WA09-T05 | `tests/system/promotion/gates.rs` |

## Chạy test

```text
cargo test -p wind-evolution --locked
cargo test -p wind-runtime --features system-gates --test beta_isolation_gates --test promotion_gates --locked
```

Lệnh thứ hai **bắt buộc** phải có `--features system-gates`: mọi `[[test]]` của
`wind-runtime` đều mang `required-features = ["system-gates"]`, nên thiếu nó
cargo **báo lỗi và exit 101** chứ không chạy.

Đo thật (2026-09-28), không suy đoán:

| lệnh | exit | số test thực sự chạy |
|---|---|---|
| `cargo test -p wind-runtime --test beta_isolation_gates --test promotion_gates --locked` | **101** | 0 — `error: target 'beta_isolation_gates' ... requires the features: 'system-gates'` |
| `cargo test -p wind-runtime --features system-gates --test beta_isolation_gates --test promotion_gates --locked` | **101** | 0 — **bị chặn**, không phải do gate |

Gate thiếu feature **fail-closed đỏ, không phải xanh rỗng** — đây là tin tốt.
Còn lệnh có `--features` thì hiện **không chạy được**: `wind-runtime` kéo
`wind-integration-host` / `-blender` / `-browser` / `-desktop`, cả 4 đang còn
conflict marker nên `cargo check -p wind-runtime --lib` cũng exit 101. Nghĩa là
ở trạng thái stash-pop dở này, **hai gate `beta_isolation_gates` và
`promotion_gates` chưa từng chạy được** — đừng coi là đã xanh.
