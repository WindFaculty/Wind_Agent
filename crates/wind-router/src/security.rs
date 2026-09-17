//! Bind-time security validation (ADR-017 §3.4, §10).
//!
//! The service is loopback-first. Binding a non-loopback address without a
//! local token would expose request submission, cancellation and the event
//! stream to the network, so the service **refuses to start** instead of
//! failing open. Loopback binds stay token-optional for local development.

use std::net::SocketAddr;

/// Fail-closed bind rule: a non-loopback address requires a non-empty token.
///
/// Returns a human-readable reason on rejection; the caller turns it into an
/// error (binary startup or `http::serve`/`spawn` for embedded services).
pub fn validate_bind_security(addr: SocketAddr, token: Option<&str>) -> Result<(), String> {
    if addr.ip().is_loopback() {
        return Ok(());
    }
    match token {
        Some(value) if !value.trim().is_empty() => Ok(()),
        _ => Err(format!(
            "refusing to bind non-loopback address {addr} without a token: \
             set WIND_ROUTER_TOKEN (or configure service.token) before exposing the router"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_binds_do_not_require_a_token() {
        for addr in ["127.0.0.1:8099", "[::1]:8099"] {
            let addr: SocketAddr = addr.parse().unwrap();
            assert!(validate_bind_security(addr, None).is_ok());
        }
    }

    #[test]
    fn non_loopback_binds_require_a_non_empty_token() {
        let remote: SocketAddr = "0.0.0.0:8099".parse().unwrap();
        assert!(validate_bind_security(remote, None).is_err());
        assert!(validate_bind_security(remote, Some("")).is_err());
        assert!(validate_bind_security(remote, Some("   ")).is_err());
        assert!(validate_bind_security(remote, Some("local-secret")).is_ok());

        let routable: SocketAddr = "10.0.0.5:8099".parse().unwrap();
        assert!(validate_bind_security(routable, None).is_err());
        assert!(validate_bind_security(routable, Some("local-secret")).is_ok());
    }
}
