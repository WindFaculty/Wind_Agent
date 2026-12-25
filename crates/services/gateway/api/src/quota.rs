//! What a provider said when it refused a call for its rate limit.

use std::time::Duration;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaDimension {
    Rpm,
    Tpm,
    Rpd,
    Tpd,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotaViolation {
    pub dimension: QuotaDimension,
    pub limit: Option<u64>,
    pub model: Option<String>,
    pub tier: Option<String>,
    pub quota_id: Option<String>,
    pub quota_metric: Option<String>,
}

/// Structured rate-limit metadata extracted from a provider's HTTP 429 response
/// (notably Google's `google.rpc.QuotaFailure` + `google.rpc.RetryInfo` body)
/// or standard `x-ratelimit-*` headers.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct RateLimitNotice {
    pub retry_delay: Option<Duration>,
    pub violations: Vec<QuotaViolation>,
    pub daily_exhausted: bool,
    pub zero_quota: bool,
    pub tier: Option<String>,
    pub rpm_limit: Option<u64>,
    pub tpm_limit: Option<u64>,
    pub rpd_limit: Option<u64>,
    pub tpd_limit: Option<u64>,
    pub last_quota_id: Option<String>,
}

impl RateLimitNotice {
    #[must_use]
    pub fn has_structured_info(&self) -> bool {
        self.retry_delay.is_some()
            || !self.violations.is_empty()
            || self.daily_exhausted
            || self.zero_quota
            || self.rpm_limit.is_some()
            || self.tpm_limit.is_some()
            || self.rpd_limit.is_some()
            || self.tpd_limit.is_some()
    }

    /// Formats a concise Vietnamese summary for error display and diagnostics.
    #[must_use]
    pub fn summary_vi(&self) -> String {
        let mut parts = Vec::new();
        if let Some(tier) = &self.tier {
            parts.push(tier.clone());
        }
        if self.zero_quota {
            parts.push("hạn mức = 0 (không khả dụng ở gói hiện tại)".to_string());
        } else if self.daily_exhausted {
            if let Some(rpd) = self.rpd_limit {
                parts.push(format!("hết hạn mức ngày ({rpd} RPD)"));
            } else if let Some(tpd) = self.tpd_limit {
                parts.push(format!("hết hạn mức token ngày ({tpd} TPD)"));
            } else {
                parts.push("hết hạn mức ngày (đặt lại 00:00 giờ Thái Bình Dương)".to_string());
            }
        } else {
            if let Some(rpm) = self.rpm_limit {
                parts.push(format!("vượt {rpm} RPM"));
            }
            if let Some(tpm) = self.tpm_limit {
                parts.push(format!("vượt {tpm} TPM"));
            }
        }
        if let Some(delay) = self.retry_delay
            && !self.daily_exhausted
            && !self.zero_quota
        {
            parts.push(format!("thử lại sau {}s", delay.as_secs()));
        }
        if parts.is_empty() {
            "vượt giới hạn tần suất (429)".to_string()
        } else {
            parts.join(" · ")
        }
    }
}
