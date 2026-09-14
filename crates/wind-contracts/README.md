# wind-contracts (compatibility bridge)

P11 dissolved the contract crate. Every owner symbol moved to its capability and
this crate now only re-exports them explicitly so existing callers keep
compiling until **P13 deletes this crate**.

| Legacy path | Owner |
|---|---|
| `wind_contracts::{CommandEnvelope, EventEnvelope, CommandReceipt, ContractError}` | `wind-protocol` |
| `wind_contracts::schema::*` | `wind-protocol::schema` (+ `wind-model::schema` for the model protocol) |
| `wind_contracts::model::*`, `dto::{ChatMessage, ChatRole, ContentBlock, ToolSchema}` | `wind-model::domain` |
| `wind_contracts::dto::{CanonicalToolCall, ToolResult, ...}`, `tool::{ToolOperation, ToolExecutionReceipt, ...}` | `wind-tooling::domain` |
| `wind_contracts::policy::*`, `tool::{ApprovalRequest, ApprovalDecision}` | `wind-security::{policy, approval}` |
| `wind_contracts::tool::{VerificationRequest, VerificationResult}` | `wind-agent::verification` |
| `wind_contracts::{Clock, SystemClock, IdKind, IdSource}` | `wind-kernel` |

Remaining compatibility code (documented, removed at P13):

- `tool::{canonical_arguments, arguments_hash}` keep the old `ContractError` return type and delegate to `wind-tooling`.
- `schema::generate_all` concatenates the protocol and model owner generators in the historical order.

New code must import from the owner crate, never from this bridge.
