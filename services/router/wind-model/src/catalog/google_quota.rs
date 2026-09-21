//! Account-scoped Google quota evidence supplied from the provider dashboard.
//!
//! Dashboard labels are deliberately kept separate from provider-facing model
//! IDs. The snapshot proves account quota only; it does not prove an API model
//! ID, protocol support, pricing, tools, vision, or general availability.

use serde::Deserialize;
use std::sync::OnceLock;

const SNAPSHOT_JSON: &str = include_str!("../../data/google-quota-2026-09-21.json");

/// One dashboard quota ceiling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuotaCeiling {
    /// The dashboard reported a positive numeric ceiling.
    Limited(u64),
    /// The dashboard reported `Unlimited`.
    Unlimited,
    /// The dashboard reported a zero ceiling (`0 / 0`).
    Unavailable,
    /// The dashboard displayed no value (`-`).
    NotReported,
}

impl<'de> Deserialize<'de> for QuotaCeiling {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum WireValue {
            Number(u64),
            Label(String),
            Missing(Option<()>),
        }

        match WireValue::deserialize(deserializer)? {
            WireValue::Number(0) => Ok(Self::Unavailable),
            WireValue::Number(value) => Ok(Self::Limited(value)),
            WireValue::Label(value) if value.eq_ignore_ascii_case("unlimited") => {
                Ok(Self::Unlimited)
            }
            WireValue::Label(value) => Err(serde::de::Error::custom(format!(
                "unsupported quota label {value:?}"
            ))),
            WireValue::Missing(None) => Ok(Self::NotReported),
            WireValue::Missing(Some(())) => Err(serde::de::Error::custom(
                "quota value must be a number, `unlimited`, or null",
            )),
        }
    }
}

impl QuotaCeiling {
    /// Whether the dashboard permits this metric at all.
    pub fn has_capacity(self) -> bool {
        matches!(self, Self::Limited(_) | Self::Unlimited)
    }
}

/// Quota evidence for one dashboard model label.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GoogleModelQuota {
    pub dashboard_model: String,
    pub category: String,
    /// Intentionally absent until an API/catalog probe resolves it.
    pub api_model_id: Option<String>,
    pub rpm: QuotaCeiling,
    pub tpm: QuotaCeiling,
    pub rpd: QuotaCeiling,
}

impl GoogleModelQuota {
    /// Conservative request admission: both request ceilings must have
    /// capacity. TPM may be unreported for media models, but a zero RPM/RPD
    /// still makes the row unavailable.
    pub fn has_request_capacity(&self) -> bool {
        self.rpm.has_capacity() && self.rpd.has_capacity()
    }
}

/// Immutable, account-scoped dashboard snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GoogleQuotaSnapshot {
    pub provider: String,
    pub observed_on: String,
    pub source: String,
    pub scope: String,
    pub current_usage_note: String,
    pub models: Vec<GoogleModelQuota>,
}

impl GoogleQuotaSnapshot {
    pub fn model(&self, dashboard_model: &str) -> Option<&GoogleModelQuota> {
        self.models
            .iter()
            .find(|record| record.dashboard_model == dashboard_model)
    }
}

/// Parsed builtin quota evidence. Parsing once keeps callers cheap while a
/// malformed checked-in asset fails loudly during development/startup.
pub fn google_quota_snapshot() -> &'static GoogleQuotaSnapshot {
    static SNAPSHOT: OnceLock<GoogleQuotaSnapshot> = OnceLock::new();
    SNAPSHOT.get_or_init(|| {
        serde_json::from_str(SNAPSHOT_JSON).expect("checked-in Google quota snapshot must be valid")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supplied_dashboard_snapshot_is_loaded_without_inventing_api_ids() {
        let snapshot = google_quota_snapshot();
        assert_eq!(snapshot.provider, "google");
        assert_eq!(snapshot.observed_on, "2026-09-21");
        assert_eq!(snapshot.models.len(), 42);
        assert!(snapshot
            .models
            .iter()
            .all(|record| record.api_model_id.is_none()));
    }

    #[test]
    fn numeric_zero_unlimited_and_missing_have_distinct_meanings() {
        let snapshot = google_quota_snapshot();
        let flash_lite = snapshot.model("Gemini 3.1 Flash Lite").unwrap();
        assert_eq!(flash_lite.rpm, QuotaCeiling::Limited(15));
        assert_eq!(flash_lite.tpm, QuotaCeiling::Limited(250_000));
        assert_eq!(flash_lite.rpd, QuotaCeiling::Limited(500));
        assert!(flash_lite.has_request_capacity());

        let unavailable = snapshot.model("Gemini 2 Flash").unwrap();
        assert_eq!(unavailable.rpm, QuotaCeiling::Unavailable);
        assert!(!unavailable.has_request_capacity());

        let live = snapshot.model("Gemini 3.8 Live").unwrap();
        assert_eq!(live.rpm, QuotaCeiling::Unlimited);
        assert_eq!(live.tpm, QuotaCeiling::Limited(65_000));
        assert_eq!(live.rpd, QuotaCeiling::Unlimited);

        let veo = snapshot.model("Veo 3 Generate").unwrap();
        assert_eq!(veo.tpm, QuotaCeiling::NotReported);
        assert!(!veo.has_request_capacity());
    }
}
