use std::time::{Duration, SystemTime};

use reqwest::header::{HeaderMap, RETRY_AFTER};

/// Errors the gateway can act on. `Auth` must not be retried; `RateLimited`
/// and `Overloaded` carry a `Retry-After` hint already clamped to 5..=300 s.
#[derive(Debug)]
pub enum ChatError {
    Auth,
    RateLimited(Duration),
    Overloaded(Option<Duration>),
    Server(u16),
    Client(u16, String),
    Timeout,
    Cancelled,
    Transport(reqwest::Error),
    Protocol(String),
}

impl ChatError {
    pub fn from_response(status: u16, headers: &HeaderMap, body: &str) -> Self {
        match status {
            401 | 403 => Self::Auth,
            429 => Self::RateLimited(retry_after(headers).unwrap_or(Duration::from_secs(60))),
            503 | 529 => Self::Overloaded(retry_after(headers)),
            500..=599 => Self::Server(status),
            _ => Self::Client(status, body.trim().chars().take(300).collect()),
        }
    }
}

impl std::fmt::Display for ChatError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Auth => write!(f, "authentication failed (401/403)"),
            Self::RateLimited(d) => write!(f, "rate limited, retry after {}s", d.as_secs()),
            Self::Overloaded(d) => match d {
                Some(d) => write!(f, "provider overloaded, retry after {}s", d.as_secs()),
                None => write!(f, "provider overloaded"),
            },
            Self::Server(status) => write!(f, "server error {status}"),
            Self::Client(status, body) => write!(f, "client error {status}: {body}"),
            Self::Timeout => write!(f, "stream timed out"),
            Self::Cancelled => write!(f, "cancelled"),
            Self::Transport(e) => write!(f, "transport error: {e}"),
            Self::Protocol(e) => write!(f, "protocol error: {e}"),
        }
    }
}

impl std::error::Error for ChatError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Transport(e) => Some(e),
            _ => None,
        }
    }
}

fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    headers
        .get(RETRY_AFTER)?
        .to_str()
        .ok()
        .and_then(parse_retry_after)
}

/// `Retry-After` as delay-seconds or an HTTP-date, clamped to 5..=300 s.
pub fn parse_retry_after(raw: &str) -> Option<Duration> {
    let raw = raw.trim();
    let secs = match raw.parse::<u64>() {
        Ok(secs) => secs,
        Err(_) => {
            let when = httpdate::parse_http_date(raw).ok()?;
            when.duration_since(SystemTime::now())
                .map(|d| d.as_secs())
                .unwrap_or(0)
        }
    };
    Some(Duration::from_secs(secs.clamp(5, 300)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_after_seconds_are_clamped() {
        assert_eq!(parse_retry_after("7"), Some(Duration::from_secs(7)));
        assert_eq!(parse_retry_after("1"), Some(Duration::from_secs(5)));
        assert_eq!(parse_retry_after("0"), Some(Duration::from_secs(5)));
        assert_eq!(parse_retry_after("9999"), Some(Duration::from_secs(300)));
        assert_eq!(parse_retry_after("soon"), None);
    }

    #[test]
    fn retry_after_http_date_is_supported() {
        let future = httpdate::fmt_http_date(SystemTime::now() + Duration::from_secs(120));
        let parsed = parse_retry_after(&future).unwrap();
        assert!((115..=120).contains(&parsed.as_secs()), "{parsed:?}");

        let past = httpdate::fmt_http_date(SystemTime::now() - Duration::from_secs(60));
        assert_eq!(parse_retry_after(&past), Some(Duration::from_secs(5)));
    }

    #[test]
    fn classifies_statuses() {
        let empty = HeaderMap::new();
        assert!(matches!(
            ChatError::from_response(401, &empty, ""),
            ChatError::Auth
        ));
        assert!(matches!(
            ChatError::from_response(429, &empty, ""),
            ChatError::RateLimited(d) if d == Duration::from_secs(60)
        ));
        assert!(matches!(
            ChatError::from_response(503, &empty, ""),
            ChatError::Overloaded(None)
        ));
        assert!(matches!(
            ChatError::from_response(500, &empty, ""),
            ChatError::Server(500)
        ));
        assert!(matches!(
            ChatError::from_response(400, &empty, "bad request"),
            ChatError::Client(400, body) if body == "bad request"
        ));
    }
}
