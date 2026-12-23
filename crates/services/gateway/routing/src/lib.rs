//! How the automatic model (`model.auto.get/set`) chooses: pure decisions, no
//! I/O.
//!
//! Check a [`Config`] with [`validate`] before saving it. For each turn, give
//! [`decide`] the [`TurnFacts`] and a test for whether a model can be used now;
//! it returns the models to try, in order, and why.

mod decide;
mod validate;

use serde::{Deserialize, Serialize};

pub use decide::{Cause, Decision, TurnFacts, decide};
pub use validate::{MAX_RULES, MAX_TIER_MODELS, Problem, validate};

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ModelRef {
    pub provider_id: String,
    pub model_id: String,
}

impl ModelRef {
    pub fn new(provider_id: impl Into<String>, model_id: impl Into<String>) -> Self {
        Self {
            provider_id: provider_id.into(),
            model_id: model_id.into(),
        }
    }
}

/// From the weakest up.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Strength {
    Light,
    Standard,
    Strong,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    Chat,
    Code,
    Edit,
    Research,
    Browse,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallerKind {
    Main,
    Worker,
    Assistant,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// The first model of the tier that fits the strength of the turn.
    #[default]
    Tiers,
    /// The first rule that matches.
    Rules,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tiers {
    pub light: Vec<ModelRef>,
    pub standard: Vec<ModelRef>,
    pub strong: Vec<ModelRef>,
    /// Tried after the models of the chosen tier and stronger ones.
    pub fallback: Vec<ModelRef>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Condition {
    Caller {
        caller: CallerKind,
    },
    TaskKind {
        task_kind: TaskKind,
    },
    /// The text of the turn holds this, ignoring case.
    Contains {
        text: String,
    },
    /// The turn is estimated to read more than this many tokens.
    TokensOver {
        tokens: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub enabled: bool,
    pub when: Condition,
    pub model_ref: ModelRef,
}

/// What is used in [`Mode::Rules`] when no rule gives a model.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Otherwise {
    #[default]
    Tiers,
    Model {
        model_ref: ModelRef,
    },
}

/// Backend model that classifies turns; `backend` is `ollama`, `openrouter` or `gemini`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Classifier {
    pub backend: String,
    pub model: String,
}

/// The saved settings. `classifier` and `deadline_ms` are kept for the caller,
/// which works out [`TurnFacts`] before deciding.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub revision: u64,
    pub enabled: bool,
    pub mode: Mode,
    pub tiers: Tiers,
    pub rules: Vec<Rule>,
    pub otherwise: Otherwise,
    pub classifier: Option<Classifier>,
    pub deadline_ms: u64,
}
