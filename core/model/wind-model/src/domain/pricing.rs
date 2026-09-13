//! Pricing metadata with provenance (G03 §22, P05).
//!
//! Unknown values stay `None`: a missing price is never treated as `0 USD`.
//! Moved from `wind-model-catalog`.

use serde::{Deserialize, Serialize};
use wind_kernel::Timestamp;

/// Verified price snapshot for one model. Every field is optional; a missing
/// component must be reported as UNKNOWN, never inferred as zero.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pricing {
    #[serde(default)]
    pub input_per_million_usd: Option<f64>,
    #[serde(default)]
    pub output_per_million_usd: Option<f64>,
    #[serde(default)]
    pub cache_read_per_million_usd: Option<f64>,
    #[serde(default)]
    pub cache_write_per_million_usd: Option<f64>,
    /// Where the numbers came from (endpoint/report), never "assumed".
    pub source: String,
    /// Version of the upstream pricing document at observation time.
    #[serde(default)]
    pub version: Option<String>,
    pub observed_at: Timestamp,
}

/// Multi-instance-ready pricing vocabulary: monetary metadata is owned by the
/// model domain, keyed by model id in the catalog.
pub type ModelPricing = Pricing;

/// Cost estimate outcome: unknown pricing is a first-class result.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CostEstimate {
    Known { usd: f64 },
    Unknown,
}

impl CostEstimate {
    pub fn usd(self) -> Option<f64> {
        match self {
            CostEstimate::Known { usd } => Some(usd),
            CostEstimate::Unknown => None,
        }
    }

    pub fn is_known(self) -> bool {
        matches!(self, CostEstimate::Known { .. })
    }
}

impl Pricing {
    /// Estimate a request cost. Returns UNKNOWN when either token component's
    /// price is not verified. Reasoning tokens are billed as output tokens
    /// (ADR-008), so callers pass them inside `output_tokens`.
    pub fn estimate(&self, input_tokens: u64, output_tokens: u64) -> CostEstimate {
        let (Some(input_price), Some(output_price)) =
            (self.input_per_million_usd, self.output_per_million_usd)
        else {
            return CostEstimate::Unknown;
        };
        let usd = (input_tokens as f64) * input_price / 1_000_000.0
            + (output_tokens as f64) * output_price / 1_000_000.0;
        CostEstimate::Known { usd }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pricing(input: Option<f64>, output: Option<f64>) -> Pricing {
        Pricing {
            input_per_million_usd: input,
            output_per_million_usd: output,
            cache_read_per_million_usd: None,
            cache_write_per_million_usd: None,
            source: "test".to_string(),
            version: None,
            observed_at: Timestamp::from_unix_seconds(0).unwrap(),
        }
    }

    #[test]
    fn missing_price_is_unknown_not_zero() {
        assert_eq!(
            pricing(None, Some(1.0)).estimate(100, 100),
            CostEstimate::Unknown
        );
        assert_eq!(
            pricing(Some(1.0), None).estimate(100, 100),
            CostEstimate::Unknown
        );
        let known = pricing(Some(1.0), Some(2.0)).estimate(1_000_000, 500_000);
        assert_eq!(known, CostEstimate::Known { usd: 2.0 });
    }
}
