//! MCP tool naming, sanitisation and credential target derivation
//! (DES-G5-107, SEC-G5-002, SEC-G5-006, POC-G5-001).

use sha2::{Digest, Sha256};
use windagent_protocol::Profile;

/// Maximum tool name length exposed to model providers (DES-G5-107, POC-G5-001).
pub const MAX_MCP_TOOL_NAME_LEN: usize = 64;

/// Prefix shared by all MCP tools in `ToolRegistry` and `mode_gate`.
pub const MCP_TOOL_PREFIX: &str = "mcp__";

/// Sanitises one identifier segment to `[A-Za-z0-9_-]`.
#[must_use]
pub fn sanitize_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() { "_".to_string() } else { out }
}

/// Builds the registry tool name `mcp__<server>__<tool>` sanitised to
/// `[A-Za-z0-9_-]` and capped at 64 characters with a deterministic SHA-256
/// suffix when truncation is required (DES-G5-107, POC-G5-001).
#[must_use]
pub fn format_mcp_tool_name(server: &str, tool: &str) -> String {
    let s = sanitize_segment(server);
    let t = sanitize_segment(tool);
    let full = format!("{MCP_TOOL_PREFIX}{s}__{t}");
    if full.len() <= MAX_MCP_TOOL_NAME_LEN {
        return full;
    }
    let mut hasher = Sha256::new();
    hasher.update(server.as_bytes());
    hasher.update([0u8]);
    hasher.update(tool.as_bytes());
    let digest = hasher.finalize();
    let suffix = format!(
        "_{:02x}{:02x}{:02x}{:02x}",
        digest[0], digest[1], digest[2], digest[3]
    );
    let prefix_len = MAX_MCP_TOOL_NAME_LEN - suffix.len();
    format!("{}{}", &full[..prefix_len], suffix)
}

/// Validates a server ID for use in config and credential target derivation.
pub fn validate_server_id(server_id: &str) -> Result<String, String> {
    let trimmed = server_id.trim();
    if trimmed.is_empty() {
        return Err("server_id không được rỗng".to_string());
    }
    if trimmed.len() > 48 {
        return Err("server_id vượt quá 48 ký tự".to_string());
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(
            "server_id chỉ chấp nhận chữ thường, số và các ký tự '.', '_', '-'".to_string(),
        );
    }
    Ok(trimmed.to_string())
}

/// Sanitises an arbitrary imported server name into a valid `server_id`.
pub fn normalize_imported_server_id(raw: &str) -> Result<String, String> {
    let lower: String = raw
        .trim()
        .chars()
        .map(|ch| {
            let c = ch.to_ascii_lowercase();
            if c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = lower.trim_matches('-').to_string();
    if trimmed.is_empty() {
        return Err(format!("tên server MCP không hợp lệ: {raw}"));
    }
    if trimmed.len() <= 48 {
        return Ok(trimmed);
    }
    let digest = Sha256::digest(raw.as_bytes());
    let suffix = format!(
        "-{:02x}{:02x}{:02x}{:02x}",
        digest[0], digest[1], digest[2], digest[3]
    );
    Ok(format!("{}{}", &trimmed[..48 - suffix.len()], suffix))
}

fn validate_provider_segment(provider: &str) -> Result<(), String> {
    if provider.is_empty() || provider.len() > 64 {
        return Err(format!(
            "tên credential provider vượt quá 64 ký tự hoặc rỗng: {provider}"
        ));
    }
    if !provider
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(format!("tên credential provider không hợp lệ: {provider}"));
    }
    Ok(())
}

/// Derives the Windows Credential Manager target `WindAgentV2.<Profile>/mcp.<server>.<var_lower>`
/// per SEC-G5-002.
pub fn derive_var_credential_target(
    profile: Profile,
    server_id: &str,
    var_name: &str,
) -> Result<String, String> {
    let server = validate_server_id(server_id)?;
    let var_lower = var_name.trim().to_ascii_lowercase();
    if var_lower.is_empty() {
        return Err("tên biến env/header không được rỗng".to_string());
    }
    let provider = format!("mcp.{server}.{var_lower}");
    validate_provider_segment(&provider)?;
    Ok(windagent_platform::cred::target(profile, &provider))
}

/// Derives the OAuth token target `WindAgentV2.<Profile>/mcp.<server>.oauth` (SEC-G5-006).
pub fn derive_oauth_credential_target(profile: Profile, server_id: &str) -> Result<String, String> {
    let server = validate_server_id(server_id)?;
    let provider = format!("mcp.{server}.oauth");
    validate_provider_segment(&provider)?;
    Ok(windagent_platform::cred::target(profile, &provider))
}

/// Derives the PAT fallback target `WindAgentV2.<Profile>/mcp.<server>.pat` (SEC-G5-006).
pub fn derive_pat_credential_target(profile: Profile, server_id: &str) -> Result<String, String> {
    let server = validate_server_id(server_id)?;
    let provider = format!("mcp.{server}.pat");
    validate_provider_segment(&provider)?;
    Ok(windagent_platform::cred::target(profile, &provider))
}

/// Ensures a caller-supplied credential target belongs to WindAgent's namespace.
pub fn validate_credential_target(target: &str) -> Result<(), String> {
    let valid = [Profile::Dev, Profile::Production]
        .into_iter()
        .any(|profile| {
            target
                .strip_prefix(profile.credential_namespace())
                .and_then(|rest| rest.strip_prefix('/'))
                .is_some_and(|provider| validate_provider_segment(provider).is_ok())
        });
    if valid {
        Ok(())
    } else {
        Err(format!(
            "tham chiếu credential không thuộc không gian tên WindAgent: {target}"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_standard_and_sanitized_tool_names() {
        assert_eq!(
            format_mcp_tool_name("github", "get_issue"),
            "mcp__github__get_issue"
        );
        assert_eq!(
            format_mcp_tool_name("my.server/1", "tool:read file"),
            "mcp__my_server_1__tool_read_file"
        );
    }

    #[test]
    fn truncates_long_names_to_64_chars_with_distinct_hash_suffix() {
        let server = "very-long-enterprise-mcp-server-name";
        let tool_a = "execute_complex_database_aggregation_query_variant_alpha";
        let tool_b = "execute_complex_database_aggregation_query_variant_beta";
        let name_a = format_mcp_tool_name(server, tool_a);
        let name_b = format_mcp_tool_name(server, tool_b);
        assert_eq!(name_a.len(), MAX_MCP_TOOL_NAME_LEN);
        assert_eq!(name_b.len(), MAX_MCP_TOOL_NAME_LEN);
        assert_ne!(name_a, name_b);
        assert!(name_a.starts_with(MCP_TOOL_PREFIX));
        assert!(
            name_a
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        );
    }

    #[test]
    fn derives_valid_credential_targets_and_rejects_oversize() {
        let target = derive_var_credential_target(Profile::Dev, "github", "API_TOKEN").unwrap();
        assert_eq!(target, "WindAgentV2.Dev/mcp.github.api_token");
        assert!(validate_credential_target(&target).is_ok());

        let oauth = derive_oauth_credential_target(Profile::Dev, "github").unwrap();
        assert_eq!(oauth, "WindAgentV2.Dev/mcp.github.oauth");

        let pat = derive_pat_credential_target(Profile::Production, "github").unwrap();
        assert_eq!(pat, "WindAgentV2.Prod/mcp.github.pat");

        let too_long = derive_var_credential_target(
            Profile::Dev,
            "a-very-long-server-identifier-name-here",
            "extremely_long_environment_variable_name_exceeding_limit",
        );
        assert!(too_long.is_err());
    }
}
