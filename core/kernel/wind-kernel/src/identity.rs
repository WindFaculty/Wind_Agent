//! Canonical typed identifiers (G00-03, `docs/contracts/identifiers.md`);
//! moved to the kernel at P02.
//!
//! Each entity gets a distinct newtype so a `SessionId` can never be passed
//! where a `WorkspaceId` is expected (DOMAIN-001). IDs are opaque: the prefix
//! is a validation aid, never an authority signal. Prefixes follow the G00
//! table; the body is restricted to ASCII alphanumerics, `_` and `-`.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use thiserror::Error;

/// Maximum accepted ID length in bytes (DOMAIN-002: oversized IDs rejected).
pub const MAX_ID_LEN: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum IdError {
    #[error("identifier is empty")]
    Empty,
    #[error("identifier is too long: {len} bytes > {max} bytes")]
    TooLong { len: usize, max: usize },
    #[error("identifier {value:?} does not start with expected prefix {expected:?}")]
    BadPrefix {
        expected: &'static str,
        value: String,
    },
    #[error("identifier {value:?} has a malformed body after prefix {expected:?}")]
    Malformed {
        expected: &'static str,
        value: String,
    },
}

fn validate_id(prefix: &'static str, value: &str) -> Result<(), IdError> {
    if value.is_empty() {
        return Err(IdError::Empty);
    }
    if value.len() > MAX_ID_LEN {
        return Err(IdError::TooLong {
            len: value.len(),
            max: MAX_ID_LEN,
        });
    }
    let Some(body) = value.strip_prefix(prefix) else {
        return Err(IdError::BadPrefix {
            expected: prefix,
            value: value.to_string(),
        });
    };
    if body.is_empty()
        || !body
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(IdError::Malformed {
            expected: prefix,
            value: value.to_string(),
        });
    }
    Ok(())
}

macro_rules! define_id {
    ($(#[$meta:meta])* $name:ident, $prefix:literal) => {
        $(#[$meta])*
        #[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(String);

        impl $name {
            /// Canonical prefix owned by this identifier type.
            pub const PREFIX: &'static str = $prefix;

            /// Validate and construct an identifier.
            pub fn new(value: impl Into<String>) -> Result<Self, IdError> {
                let value = value.into();
                validate_id(Self::PREFIX, &value)?;
                Ok(Self(value))
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }

            pub fn into_string(self) -> String {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}({})", stringify!($name), self.0)
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(&self.0)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let raw = String::deserialize(deserializer)?;
                Self::new(raw).map_err(serde::de::Error::custom)
            }
        }

        impl TryFrom<String> for $name {
            type Error = IdError;
            fn try_from(value: String) -> Result<Self, Self::Error> {
                Self::new(value)
            }
        }

        impl TryFrom<&str> for $name {
            type Error = IdError;
            fn try_from(value: &str) -> Result<Self, Self::Error> {
                Self::new(value)
            }
        }
    };
}

define_id!(
    /// Identifies the principal (human/system) that owns a request.
    PrincipalId,
    "prn_"
);
define_id!(
    /// Registered workspace identity (ADR-006).
    WorkspaceId,
    "wsp_"
);
define_id!(
    /// Repository identity inside a workspace.
    RepositoryId,
    "repo_"
);
define_id!(
    /// Durable execution boundary (ADR-002).
    SessionId,
    "ses_"
);
define_id!(
    /// Conversational atomic boundary.
    TurnId,
    "trn_"
);
define_id!(
    /// Schedulable unit of work.
    TaskId,
    "tsk_"
);
define_id!(
    /// One claim/attempt of a task.
    TaskAttemptId,
    "tatt_"
);
define_id!(
    /// Actor identity; never a persistence authority.
    AgentId,
    "agt_"
);
define_id!(
    /// One agent run inside a turn.
    AgentRunId,
    "arun_"
);
define_id!(
    /// A command that was issued.
    CommandId,
    "cmd_"
);
define_id!(
    /// A durable or transient event.
    EventId,
    "evt_"
);
define_id!(
    /// Metadata handle of a finalized artifact.
    ArtifactId,
    "art_"
);
define_id!(
    /// Derived session snapshot (never an authority).
    SnapshotId,
    "snp_"
);
define_id!(
    /// Operation bound to approval/tool call.
    OperationId,
    "op_"
);
define_id!(
    /// Canonical tool call created by Rust, never by the provider.
    ToolCallId,
    "tl_"
);
define_id!(
    /// Correlation value threaded through command -> event -> attempts.
    CorrelationId,
    "corr_"
);
define_id!(
    /// JSON-RPC request id; scoped to worker generations.
    RequestId,
    "req-"
);
define_id!(
    /// LLM provider routing identity.
    ModelId,
    "mdl_"
);
define_id!(
    /// Approval decision authority.
    ApprovalId,
    "apr_"
);
define_id!(
    /// Workspace authority grant.
    WorkspaceAuthority,
    "wauth_"
);

/// Entity kinds that need runtime-allocated IDs (G02). The runtime owns ID
/// creation; model/client/Python-supplied IDs are never authority (identifier
/// rule 2). Moved to the kernel at P05 from `wind-contracts::ports`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IdKind {
    Principal,
    Workspace,
    Session,
    Turn,
    Task,
    TaskAttempt,
    Agent,
    AgentRun,
    Command,
    Event,
    Artifact,
    Snapshot,
    Correlation,
    ToolCall,
    Operation,
}

impl IdKind {
    pub const fn prefix(self) -> &'static str {
        match self {
            IdKind::Principal => PrincipalId::PREFIX,
            IdKind::Workspace => WorkspaceId::PREFIX,
            IdKind::Session => SessionId::PREFIX,
            IdKind::Turn => TurnId::PREFIX,
            IdKind::Task => TaskId::PREFIX,
            IdKind::TaskAttempt => TaskAttemptId::PREFIX,
            IdKind::Agent => AgentId::PREFIX,
            IdKind::AgentRun => AgentRunId::PREFIX,
            IdKind::Command => CommandId::PREFIX,
            IdKind::Event => EventId::PREFIX,
            IdKind::Artifact => ArtifactId::PREFIX,
            IdKind::Snapshot => SnapshotId::PREFIX,
            IdKind::Correlation => CorrelationId::PREFIX,
            IdKind::ToolCall => ToolCallId::PREFIX,
            IdKind::Operation => OperationId::PREFIX,
        }
    }
}

/// ID source port. Production injects a time-ordered generator; tests inject
/// a deterministic fixture so runs are reproducible.
pub trait IdSource: Send + Sync {
    fn next_id(&self, kind: IdKind) -> String;
}

/// Canonical `(name, prefix)` list consumed by schema generation (`ids.schema.json`).
pub const ID_SPECS: &[(&str, &str)] = &[
    ("PrincipalId", PrincipalId::PREFIX),
    ("WorkspaceId", WorkspaceId::PREFIX),
    ("RepositoryId", RepositoryId::PREFIX),
    ("SessionId", SessionId::PREFIX),
    ("TurnId", TurnId::PREFIX),
    ("TaskId", TaskId::PREFIX),
    ("TaskAttemptId", TaskAttemptId::PREFIX),
    ("AgentId", AgentId::PREFIX),
    ("AgentRunId", AgentRunId::PREFIX),
    ("CommandId", CommandId::PREFIX),
    ("EventId", EventId::PREFIX),
    ("ArtifactId", ArtifactId::PREFIX),
    ("SnapshotId", SnapshotId::PREFIX),
    ("OperationId", OperationId::PREFIX),
    ("ToolCallId", ToolCallId::PREFIX),
    ("CorrelationId", CorrelationId::PREFIX),
    ("RequestId", RequestId::PREFIX),
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::any::TypeId;

    #[test]
    fn accepts_contract_examples() {
        assert!(SessionId::new("ses_01J8Z5C9K2").is_ok());
        assert!(CommandId::new("cmd_01J8Z5C9K2").is_ok());
        assert!(PrincipalId::new("prn_dev").is_ok());
        assert!(RequestId::new("req-1").is_ok());
        assert!(TaskAttemptId::new("tatt_01J8Z5C9K5").is_ok());
    }

    #[test]
    fn rejects_empty_oversized_malformed_and_wrong_prefix() {
        assert_eq!(SessionId::new(""), Err(IdError::Empty));
        let huge = format!("ses_{}", "a".repeat(MAX_ID_LEN));
        assert!(matches!(SessionId::new(huge), Err(IdError::TooLong { .. })));
        assert!(matches!(
            SessionId::new("ses_"),
            Err(IdError::Malformed { .. })
        ));
        assert!(matches!(
            SessionId::new("ses_bad body"),
            Err(IdError::Malformed { .. })
        ));
        assert!(matches!(
            SessionId::new("wsp_01J8Z5C9K2"),
            Err(IdError::BadPrefix { .. })
        ));
    }

    #[test]
    fn id_types_are_distinct_at_compile_time() {
        assert_ne!(
            TypeId::of::<SessionId>(),
            TypeId::of::<WorkspaceId>(),
            "SessionId and WorkspaceId must be distinct types"
        );
        assert_ne!(TypeId::of::<TaskId>(), TypeId::of::<TurnId>());
        assert_ne!(TypeId::of::<CommandId>(), TypeId::of::<EventId>());
    }

    #[test]
    fn serde_roundtrip() {
        let id = WorkspaceId::new("wsp_01J8Z5C9K2").unwrap();
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(json, "\"wsp_01J8Z5C9K2\"");
        let parsed: WorkspaceId = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, id);
        assert!(serde_json::from_str::<WorkspaceId>("\"ses_x\"").is_err());
    }
}
