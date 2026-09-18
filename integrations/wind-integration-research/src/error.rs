//! Typed research failures. Every verifier finding has a stable code so a gate
//! can assert on it without parsing prose.

use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Error)]
pub enum ResearchError {
    #[error("unit mismatch: {left} vs {right}")]
    UnitMismatch { left: String, right: String },
    #[error("currency conversion {from} -> {to} needs an explicit rate and as-of source")]
    CurrencyRateRequired { from: String, to: String },
    #[error("calculation {calculation} does not reproduce its stored output")]
    ArithmeticMismatch { calculation: String },
    #[error("claim {claim} cites source {source_id} which is not in the report")]
    FabricatedCitation { claim: String, source_id: String },
    #[error("claim {claim} is timestamped before its source was published")]
    TimeMismatch { claim: String },
    #[error("fact claim {claim} has no evidence")]
    UnsupportedFact { claim: String },
    #[error("claim {claim} is an estimate/inference without confidence")]
    MissingConfidence { claim: String },
    #[error("action {action} is outside the research scope")]
    OutOfScope { action: String },
    #[error("action {action} requires trading permission which research never carries")]
    TradingNotPermitted { action: String },
    #[error("unknown unit code {0}")]
    UnknownUnit(String),
    #[error("invalid research input: {0}")]
    Invalid(String),
}

impl ResearchError {
    pub fn code(&self) -> &'static str {
        match self {
            ResearchError::UnitMismatch { .. } => "unit_mismatch",
            ResearchError::CurrencyRateRequired { .. } => "currency_rate_required",
            ResearchError::ArithmeticMismatch { .. } => "arithmetic_mismatch",
            ResearchError::FabricatedCitation { .. } => "fabricated_citation",
            ResearchError::TimeMismatch { .. } => "time_mismatch",
            ResearchError::UnsupportedFact { .. } => "unsupported_fact",
            ResearchError::MissingConfidence { .. } => "missing_confidence",
            ResearchError::OutOfScope { .. } => "out_of_scope",
            ResearchError::TradingNotPermitted { .. } => "trading_not_permitted",
            ResearchError::UnknownUnit(_) => "unknown_unit",
            ResearchError::Invalid(_) => "invalid",
        }
    }
}
