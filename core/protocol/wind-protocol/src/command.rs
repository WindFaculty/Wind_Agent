//! `CommandEnvelope` v1 (protocol-v1 §3) and its typed validation.

use crate::error::ContractError;
use crate::version::{IdempotencyKey, ResourceVersion, SchemaVersion};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use wind_kernel::{
    CommandId, CorrelationId, PrincipalId, SessionId, TaskAttemptId, TaskId, TurnId,
};

/// Command kinds owned by the contract (schema: `$defs.commandKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CommandKind {
    #[serde(rename = "session.create")]
    SessionCreate,
    #[serde(rename = "session.start")]
    SessionStart,
    #[serde(rename = "session.pause")]
    SessionPause,
    #[serde(rename = "session.resume")]
    SessionResume,
    #[serde(rename = "session.complete")]
    SessionComplete,
    #[serde(rename = "session.cancel")]
    SessionCancel,
    #[serde(rename = "session.archive")]
    SessionArchive,
    #[serde(rename = "session.fork")]
    SessionFork,
    #[serde(rename = "turn.submit")]
    TurnSubmit,
    #[serde(rename = "turn.cancel")]
    TurnCancel,
    #[serde(rename = "task.retry")]
    TaskRetry,
    #[serde(rename = "approval.decide")]
    ApprovalDecide,
}

impl CommandKind {
    pub const ALL: [CommandKind; 12] = [
        CommandKind::SessionCreate,
        CommandKind::SessionStart,
        CommandKind::SessionPause,
        CommandKind::SessionResume,
        CommandKind::SessionComplete,
        CommandKind::SessionCancel,
        CommandKind::SessionArchive,
        CommandKind::SessionFork,
        CommandKind::TurnSubmit,
        CommandKind::TurnCancel,
        CommandKind::TaskRetry,
        CommandKind::ApprovalDecide,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            CommandKind::SessionCreate => "session.create",
            CommandKind::SessionStart => "session.start",
            CommandKind::SessionPause => "session.pause",
            CommandKind::SessionResume => "session.resume",
            CommandKind::SessionComplete => "session.complete",
            CommandKind::SessionCancel => "session.cancel",
            CommandKind::SessionArchive => "session.archive",
            CommandKind::SessionFork => "session.fork",
            CommandKind::TurnSubmit => "turn.submit",
            CommandKind::TurnCancel => "turn.cancel",
            CommandKind::TaskRetry => "task.retry",
            CommandKind::ApprovalDecide => "approval.decide",
        }
    }

    /// Parse a command kind. Returns `None` for unknown kinds; validation is
    /// the caller's responsibility.
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(kind: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == kind)
    }

    /// Whether the command mutates state and therefore requires an
    /// `idempotency_key` (protocol-v1 §3).
    pub const fn is_mutating(self) -> bool {
        true
    }

    /// Required payload fields, mirrors protocol-v1 §3 payload table.
    fn payload_spec(self) -> &'static [(&'static str, PayloadRule)] {
        use PayloadRule::*;
        match self {
            CommandKind::SessionCreate => {
                &[("workspace_id", NonEmptyString), ("mode", SessionMode)]
            }
            CommandKind::SessionStart
            | CommandKind::SessionPause
            | CommandKind::SessionComplete
            | CommandKind::SessionCancel
            | CommandKind::SessionArchive => &[("session_id", SessionIdRule)],
            CommandKind::SessionResume | CommandKind::SessionFork => {
                &[("session_id", SessionIdRule)]
            }
            CommandKind::TurnSubmit => &[("session_id", SessionIdRule), ("input", InputObject)],
            CommandKind::TurnCancel => &[("turn_id", TurnIdRule)],
            CommandKind::TaskRetry => &[("task_id", TaskIdRule), ("attempt_id", AttemptIdRule)],
            CommandKind::ApprovalDecide => &[
                ("approval_id", NonEmptyString),
                ("decision", ApprovalDecision),
                ("operation_hash", NonEmptyString),
                ("decision_version", PositiveInteger),
            ],
        }
    }

    fn optional_payload_fields(self) -> &'static [&'static str] {
        match self {
            CommandKind::TurnSubmit => &["control_execution"],
            CommandKind::TurnCancel => &["reason"],
            CommandKind::SessionFork => &["at_turn_id"],
            _ => &[],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PayloadRule {
    NonEmptyString,
    SessionIdRule,
    TurnIdRule,
    TaskIdRule,
    AttemptIdRule,
    SessionMode,
    ApprovalDecision,
    PositiveInteger,
    InputObject,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrincipalKindValue {
    LocalUser,
    System,
    Worker,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Principal {
    pub principal_id: PrincipalId,
    pub kind: PrincipalKindValue,
}

/// Canonical command envelope (schema: `command-envelope.schema.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandEnvelope {
    pub command_id: CommandId,
    pub kind: CommandKind,
    pub schema_version: SchemaVersion,
    pub correlation_id: CorrelationId,
    /// Typed, nên `Deserialize` tự chạy `validate_id` — `Option<String>` trước đây
    /// cho phép mọi chuỗi tùy ý lọt qua ngay cạnh `correlation_id` đã typed.
    /// Là `CommandId` vì causation trỏ về *command* đã sinh ra nó (fixture
    /// `event-envelope.valid.json` dùng `cmd_...`), không phải correlation.
    #[serde(default)]
    pub causation_id: Option<CommandId>,
    pub idempotency_key: IdempotencyKey,
    #[serde(default)]
    pub expected_version: Option<ResourceVersion>,
    pub principal: Principal,
    pub payload: Map<String, Value>,
}

impl CommandEnvelope {
    /// Deserialize and fully validate (version, payload shape).
    pub fn from_json_str(raw: &str) -> Result<Self, ContractError> {
        let envelope: CommandEnvelope = serde_json::from_str(raw)?;
        envelope.validate()?;
        Ok(envelope)
    }

    pub fn to_json_string(&self) -> Result<String, ContractError> {
        Ok(serde_json::to_string(self)?)
    }

    pub fn to_json_string_pretty(&self) -> Result<String, ContractError> {
        Ok(serde_json::to_string_pretty(self)?)
    }

    /// Deterministic semantic validation (no side effects).
    pub fn validate(&self) -> Result<(), ContractError> {
        if !self.schema_version.is_current() {
            return Err(ContractError::UnsupportedSchemaVersion {
                found: self.schema_version.get(),
                supported: crate::version::CURRENT_SCHEMA_VERSION,
            });
        }
        if self.payload.is_empty() {
            return Err(ContractError::payload(
                self.kind.as_str(),
                "payload must not be empty",
            ));
        }

        let spec = self.kind.payload_spec();
        for (field, rule) in spec {
            let Some(value) = self.payload.get(*field) else {
                return Err(ContractError::payload(
                    self.kind.as_str(),
                    format!("missing required field {field}"),
                ));
            };
            validate_rule(field, value, *rule)?;
        }

        let allowed = spec
            .iter()
            .map(|(name, _)| *name)
            .chain(self.kind.optional_payload_fields().iter().copied())
            .collect::<Vec<_>>();
        for key in self.payload.keys() {
            if !allowed.contains(&key.as_str()) {
                return Err(ContractError::payload(
                    self.kind.as_str(),
                    format!("unknown payload field {key}"),
                ));
            }
        }
        Ok(())
    }
}

fn validate_rule(field: &str, value: &Value, rule: PayloadRule) -> Result<(), ContractError> {
    let invalid = |reason: String| ContractError::InvalidField {
        field: field.to_string(),
        reason,
    };
    match rule {
        PayloadRule::NonEmptyString => match value.as_str() {
            Some(s) if !s.trim().is_empty() => Ok(()),
            _ => Err(invalid("expected non-empty string".into())),
        },
        PayloadRule::SessionIdRule => match value.as_str() {
            Some(s) => SessionId::new(s)
                .map(|_| ())
                .map_err(|e| invalid(e.to_string())),
            None => Err(invalid("expected session_id string".into())),
        },
        PayloadRule::TurnIdRule => match value.as_str() {
            Some(s) => TurnId::new(s)
                .map(|_| ())
                .map_err(|e| invalid(e.to_string())),
            None => Err(invalid("expected turn_id string".into())),
        },
        PayloadRule::TaskIdRule => match value.as_str() {
            Some(s) => TaskId::new(s)
                .map(|_| ())
                .map_err(|e| invalid(e.to_string())),
            None => Err(invalid("expected task_id string".into())),
        },
        PayloadRule::AttemptIdRule => match value.as_str() {
            Some(s) => TaskAttemptId::new(s)
                .map(|_| ())
                .map_err(|e| invalid(e.to_string())),
            None => Err(invalid("expected attempt_id string".into())),
        },
        PayloadRule::SessionMode => match value.as_str() {
            Some("new") | Some("existing") => Ok(()),
            _ => Err(invalid("expected \"new\" or \"existing\"".into())),
        },
        PayloadRule::ApprovalDecision => match value.as_str() {
            Some("grant") | Some("deny") => Ok(()),
            _ => Err(invalid("expected \"grant\" or \"deny\"".into())),
        },
        PayloadRule::PositiveInteger => match value.as_u64() {
            Some(n) if n >= 1 => Ok(()),
            _ => Err(invalid("expected integer >= 1".into())),
        },
        PayloadRule::InputObject => match value {
            Value::Object(map) if !map.is_empty() => Ok(()),
            _ => Err(invalid("expected non-empty input object".into())),
        },
    }
}
