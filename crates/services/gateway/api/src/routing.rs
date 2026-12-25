//! Why the automatic model picked what it picked.

use serde::{Deserialize, Serialize};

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
pub enum CallerKind {
    Main,
    Worker,
    Assistant,
}

/// Why the first candidate is first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Cause {
    /// The rule at this index, counted from 0.
    Rule { index: usize },
    /// The single model of `otherwise`.
    OtherwiseModel,
    /// `used` is stronger than `wanted` when the wanted tier had nothing usable.
    Tier { wanted: Strength, used: Strength },
    /// Only the fallback models were left.
    Fallback,
    /// Nothing that is configured can be used.
    NoModel,
    /// The automatic model is turned off.
    Disabled,
}
