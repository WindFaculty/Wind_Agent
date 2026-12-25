//! Structured questions answered by a small decision model.

use std::collections::BTreeMap;
use std::time::Duration;

use crate::{BoxFuture, DecisionBackend};

/// One structured question sent to a decision backend.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum DecisionQuestion {
    Choice {
        instructions: String,
        criteria: BTreeMap<String, String>,
    },
    Noul {
        instructions: String,
        true_description: Option<String>,
        false_description: Option<String>,
    },
    Score {
        instructions: String,
        criteria: Option<Vec<String>>,
    },
}

/// Request sent to a [`DecisionClient`].
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DecisionRequest {
    pub state: String,
    pub questions: BTreeMap<String, DecisionQuestion>,
    /// Optional base64-encoded PNG images.
    pub images: Vec<String>,
    pub deadline: Duration,
}

/// Canonical parsed answer for one question key.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum DecisionAnswer {
    Choice {
        choice: String,
        confidence: Option<f64>,
        probabilities: Option<BTreeMap<String, f64>>,
    },
    Noul {
        noul: f64,
    },
    Score {
        score: f64,
    },
    NotAnswered {
        reason: String,
    },
}

/// Canonical response returned by any [`DecisionClient`] backend.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DecisionResult {
    pub answers: BTreeMap<String, DecisionAnswer>,
    pub latency_ms: u64,
}

/// Errors produced by a decision backend. Never includes raw keys or prompts.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum DecisionError {
    MissingKey { backend: DecisionBackend },
    InvalidRequest(String),
    DeadlineExceeded,
    Http { status: u16, body: String },
    Network(String),
    InvalidResponse(String),
}

impl std::fmt::Display for DecisionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingKey { backend } => {
                write!(
                    formatter,
                    "missing credential for decision backend {backend:?}"
                )
            }
            Self::InvalidRequest(message) => {
                write!(formatter, "invalid decision request: {message}")
            }
            Self::DeadlineExceeded => write!(formatter, "decision deadline exceeded"),
            Self::Http { status, body } => {
                write!(formatter, "decision backend returned HTTP {status}: {body}")
            }
            Self::Network(message) => write!(formatter, "decision network error: {message}"),
            Self::InvalidResponse(message) => {
                write!(formatter, "invalid decision response: {message}")
            }
        }
    }
}

impl std::error::Error for DecisionError {}

pub type DecisionFuture<'a> = BoxFuture<'a, Result<DecisionResult, DecisionError>>;

/// Single trait shared by all three decision backends and test mocks.
pub trait DecisionClient: Send + Sync {
    fn backend(&self) -> DecisionBackend;
    fn model(&self) -> &str;
    fn decide<'a>(&'a self, request: &'a DecisionRequest) -> DecisionFuture<'a>;
}
