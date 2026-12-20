//! Network & SSRF checks for streamable HTTP MCP endpoints (SEC-G5-008).
//!
//! Allowed schemes:
//! - `https://` to public hosts (never private/link-local/metadata IPs)
//! - `http://` ONLY on explicit loopback (`localhost`, `127.0.0.1`, `::1`)
//!
//! Redirects are disabled at the HTTP client layer so a redirect to another
//! origin is treated as a connection error.

use std::net::{IpAddr, ToSocketAddrs};

use windagent_policy::{IpClass, classify_ip};

/// Returns `true` when `host` is an explicit loopback name or literal.
#[must_use]
pub fn is_explicit_loopback_host(host: &str) -> bool {
    let normalized = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    matches!(normalized.as_str(), "localhost" | "127.0.0.1" | "::1")
}

/// Parses and validates an MCP HTTP URL syntactically (scheme + host + IP literal).
///
/// Called on configuration save/import (`mcp/upsert`, `mcp/import`). DNS
/// resolution is checked again at connect time via [`validate_mcp_url_for_connect`].
pub fn validate_mcp_url_syntax(raw_url: &str) -> Result<reqwest::Url, String> {
    let url = reqwest::Url::parse(raw_url.trim())
        .map_err(|error| format!("URL MCP không hợp lệ: {error}"))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err("URL MCP không được chứa thông tin xác thực dạng trần".to_string());
    }
    let scheme = url.scheme();
    let Some(host) = url.host_str() else {
        return Err("URL MCP thiếu tên máy chủ".to_string());
    };
    let loopback = is_explicit_loopback_host(host);
    match scheme {
        "https" => {}
        "http" if loopback => {}
        "http" => {
            return Err(
                "HTTP không mã hóa chỉ được phép cho loopback (localhost, 127.0.0.1, ::1)"
                    .to_string(),
            );
        }
        other => {
            return Err(format!(
                "Giao thức '{other}' không được phép cho MCP; chỉ hỗ trợ https hoặc http loopback"
            ));
        }
    }
    // Check IP literal immediately so private/metadata literals fail fast at config time.
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = bare.parse::<IpAddr>() {
        check_resolved_ip(ip, loopback)?;
    }
    Ok(url)
}

/// Validates URL syntax AND resolves the host to verify no private, link-local
/// (including `169.254.0.0/16` metadata) or reserved IP is targeted (SEC-G5-008).
/// Returns the resolved addresses so callers can pin the connection to them.
pub fn resolve_mcp_url_for_connect(
    raw_url: &str,
) -> Result<(reqwest::Url, Vec<IpAddr>), String> {
    let url = validate_mcp_url_syntax(raw_url)?;
    let host = url
        .host_str()
        .ok_or_else(|| "URL MCP thiếu tên máy chủ".to_string())?;
    let port = url
        .port_or_known_default()
        .ok_or_else(|| "URL MCP thiếu cổng".to_string())?;
    let loopback = is_explicit_loopback_host(host);
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = bare.parse::<IpAddr>() {
        check_resolved_ip(ip, loopback)?;
        return Ok((url, vec![ip]));
    }
    let addrs: Vec<IpAddr> = (bare, port)
        .to_socket_addrs()
        .map_err(|error| format!("Không phân giải được máy chủ MCP '{host}': {error}"))?
        .map(|socket| socket.ip())
        .collect();
    if addrs.is_empty() {
        return Err(format!(
            "Không tìm thấy địa chỉ IP cho máy chủ MCP '{host}'"
        ));
    }
    for ip in &addrs {
        check_resolved_ip(*ip, loopback)?;
    }
    Ok((url, addrs))
}

/// Validates URL syntax and resolved addresses without returning them.
pub fn validate_mcp_url_for_connect(raw_url: &str) -> Result<reqwest::Url, String> {
    resolve_mcp_url_for_connect(raw_url).map(|(url, _)| url)
}

fn check_resolved_ip(ip: IpAddr, explicit_loopback: bool) -> Result<(), String> {
    match classify_ip(ip) {
        IpClass::Public => Ok(()),
        IpClass::Loopback if explicit_loopback => Ok(()),
        IpClass::Loopback => Err(format!(
            "Máy chủ MCP phân giải về loopback ({ip}) nhưng URL không phải loopback tường minh"
        )),
        IpClass::Private => Err(format!(
            "Từ chối kết nối MCP tới địa chỉ mạng nội bộ ({ip})"
        )),
        IpClass::LinkLocal => Err(format!(
            "Từ chối kết nối MCP tới địa chỉ link-local/metadata ({ip})"
        )),
        IpClass::Other(label) => Err(format!(
            "Từ chối kết nối MCP tới địa chỉ không công khai ({label}: {ip})"
        )),
    }
}

/// Returns `scheme://host[:port]` without path, query, or userinfo for audit logs.
#[must_use]
pub fn sanitized_origin(raw_url: &str) -> String {
    match reqwest::Url::parse(raw_url.trim()) {
        Ok(url) => {
            let host = url.host_str().unwrap_or("unknown");
            match url.port() {
                Some(port) => format!("{}://{host}:{port}", url.scheme()),
                None => format!("{}://{host}", url.scheme()),
            }
        }
        Err(_) => "<invalid-url>".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_allowed_and_blocked_mcp_urls() {
        assert!(validate_mcp_url_syntax("https://api.githubcopilot.com/mcp/").is_ok());
        assert!(validate_mcp_url_syntax("http://127.0.0.1:8080/mcp").is_ok());
        assert!(validate_mcp_url_syntax("http://localhost:3000/mcp").is_ok());
        assert!(validate_mcp_url_syntax("http://[::1]:3000/mcp").is_ok());

        // Non-loopback plain HTTP is rejected.
        assert!(validate_mcp_url_syntax("http://example.com/mcp").is_err());
        // Non-HTTP(S) schemes rejected.
        assert!(validate_mcp_url_syntax("file:///etc/passwd").is_err());
        assert!(validate_mcp_url_syntax("ftp://example.com/mcp").is_err());
        // Embedded credentials rejected.
        assert!(validate_mcp_url_syntax("https://user:pass@example.com/mcp").is_err());
        // Private and link-local/metadata IPs rejected even over HTTPS.
        assert!(validate_mcp_url_syntax("https://10.0.0.1/mcp").is_err());
        assert!(validate_mcp_url_syntax("https://192.168.1.5/mcp").is_err());
        assert!(validate_mcp_url_syntax("https://169.254.169.254/latest/meta-data").is_err());
    }

    #[test]
    fn sanitized_origin_strips_path_and_query() {
        assert_eq!(
            sanitized_origin("https://example.com:8443/mcp?token=secret12345"),
            "https://example.com:8443"
        );
    }
}
