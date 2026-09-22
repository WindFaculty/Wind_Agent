//! Structured quota scope (P02 item 6).
//!
//! `quota_group` is configuration, not a free-form label: it is parsed into
//! explicit dimensions so two keys that share a quota system share one limiter
//! (for example two keys of the same Google project), while independence is a
//! deliberate configuration statement instead of an inference from a name.
//!
//! Format: `family[:account[:project[:key]]]`.

/// Failure to parse a `quota_group` string into its explicit scope dimensions.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum QuotaScopeError {
    #[error("quota scope must not be empty")]
    Empty,
    #[error("quota scope is longer than 128 characters")]
    TooLong,
    #[error("quota scope segment {0:?} is empty")]
    EmptySegment(String),
    #[error("quota scope segment {0:?} must be at most 64 characters of [A-Za-z0-9._-]")]
    InvalidSegment(String),
}

/// Structured quota scope: `family[:account[:project[:key]]]`.
///
/// `family` names the quota system (`gcp`, `openrouter`, `xkiro`, ...). Two keys
/// with the same scope share one limiter; a scope segment identifies what is
/// actually shared (for example `gcp:acct:project_a` shares the project quota
/// even when the keys differ). Independence is therefore a configuration
/// statement, never an inference.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuotaScope {
    pub family: String,
    #[serde(default)]
    pub account: Option<String>,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub key: Option<String>,
}

impl QuotaScope {
    pub fn parse(raw: &str) -> Result<Self, QuotaScopeError> {
        let raw = raw.trim();
        if raw.is_empty() {
            return Err(QuotaScopeError::Empty);
        }
        if raw.len() > 128 {
            return Err(QuotaScopeError::TooLong);
        }
        let mut segments = raw.split(':').map(str::trim);
        let family = segments.next().unwrap_or_default();
        if family.is_empty() {
            return Err(QuotaScopeError::EmptySegment(raw.to_string()));
        }
        let mut next = |label: &str| -> Result<Option<String>, QuotaScopeError> {
            match segments.next() {
                None => Ok(None),
                Some(segment) if segment.is_empty() => {
                    Err(QuotaScopeError::EmptySegment(format!("{label} in {raw}")))
                }
                Some(segment) => Ok(Some(segment.to_string())),
            }
        };
        let scope = Self {
            family: family.to_string(),
            account: next("account")?,
            project: next("project")?,
            key: next("key")?,
        };
        for segment in [
            Some(scope.family.as_str()),
            scope.account.as_deref(),
            scope.project.as_deref(),
            scope.key.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            let valid = segment.len() <= 64
                && segment
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
            if !valid {
                return Err(QuotaScopeError::InvalidSegment(segment.to_string()));
            }
        }
        Ok(scope)
    }

    /// Canonical textual identity; keys with equal canonicals share a limiter.
    pub fn canonical(&self) -> String {
        let mut parts = vec![self.family.clone()];
        for part in [&self.account, &self.project, &self.key]
            .into_iter()
            .flatten()
        {
            parts.push(part.clone());
        }
        parts.join(":")
    }

    /// Whether two credentials share one limiter (the same scope identity).
    pub fn shares_limiter_with(&self, other: &Self) -> bool {
        self == other
    }
}
