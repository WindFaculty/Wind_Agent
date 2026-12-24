//! Parsing and validation for Claude-style `mcpServers` imports and
//! `McpServerConfig` upserts (DES-G5-106, DES-G5-009, SEC-G5-002, SEC-G5-008).

use std::collections::BTreeMap;

use serde::Deserialize;
use windagent_extension_api::{McpServerConfig, McpTransport, McpVarRef};
use windagent_types::Profile;

use super::{
    naming::{
        derive_var_credential_target, normalize_imported_server_id, validate_credential_target,
        validate_server_id,
    },
    net::validate_mcp_url_syntax,
};

#[derive(Debug, Deserialize)]
struct ImportDocument {
    #[serde(rename = "mcpServers")]
    mcp_servers: BTreeMap<String, ImportedServerEntry>,
}

#[derive(Debug, Deserialize)]
struct ImportedServerEntry {
    command: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    url: Option<String>,
    #[serde(default)]
    headers: BTreeMap<String, String>,
}

/// One parsed server ready to be persisted disabled, alongside extracted secret
/// values to write into [`super::credentials::McpCredentialStore`].
#[derive(Debug, Clone)]
pub struct ImportedServer {
    pub config: McpServerConfig,
    /// `(credential_target, raw_secret_value)` pairs; never written to settings.
    pub secrets: Vec<(String, String)>,
}

/// Parses a pasted Claude-style `mcpServers` JSON payload.
///
/// Every imported server is created with `enabled: false` (DES-G5-106,
/// DES-G5-009), and all env/header values are converted into WindAgent
/// Credential Manager references so no raw value ever enters settings.
pub fn parse_mcp_import(
    profile: Profile,
    config_json: &str,
) -> Result<Vec<ImportedServer>, String> {
    let doc: ImportDocument = serde_json::from_str(config_json)
        .map_err(|error| format!("JSON mcpServers không hợp lệ: {error}"))?;
    if doc.mcp_servers.is_empty() {
        return Err("Đối tượng mcpServers rỗng".to_string());
    }
    let mut results = Vec::with_capacity(doc.mcp_servers.len());
    for (raw_name, entry) in doc.mcp_servers {
        let server_id = normalize_imported_server_id(&raw_name)?;
        let mut secrets = Vec::new();
        let transport = match (entry.command, entry.url) {
            (Some(command), None) => {
                let command = command.trim().to_string();
                if command.is_empty() {
                    return Err(format!("server '{raw_name}' thiếu command"));
                }
                let mut env_refs = Vec::with_capacity(entry.env.len());
                for (name, value) in entry.env {
                    let trimmed_name = name.trim().to_string();
                    if trimmed_name.is_empty() {
                        return Err(format!("server '{raw_name}' có biến env rỗng"));
                    }
                    let target = derive_var_credential_target(profile, &server_id, &trimmed_name)?;
                    secrets.push((target.clone(), value));
                    env_refs.push(McpVarRef {
                        name: trimmed_name,
                        credential: target,
                    });
                }
                McpTransport::Stdio {
                    command,
                    args: entry.args,
                    env: env_refs,
                }
            }
            (None, Some(url)) => {
                let url = url.trim().to_string();
                validate_mcp_url_syntax(&url)?;
                let mut header_refs = Vec::with_capacity(entry.headers.len());
                for (name, value) in entry.headers {
                    let trimmed_name = name.trim().to_string();
                    if trimmed_name.is_empty() {
                        return Err(format!("server '{raw_name}' có tên header rỗng"));
                    }
                    let target = derive_var_credential_target(profile, &server_id, &trimmed_name)?;
                    secrets.push((target.clone(), value));
                    header_refs.push(McpVarRef {
                        name: trimmed_name,
                        credential: target,
                    });
                }
                McpTransport::Http {
                    url,
                    headers: header_refs,
                }
            }
            (Some(_), Some(_)) => {
                return Err(format!(
                    "server '{raw_name}' không được khai báo đồng thời cả command và url"
                ));
            }
            (None, None) => {
                return Err(format!("server '{raw_name}' phải có command hoặc url"));
            }
        };
        results.push(ImportedServer {
            config: McpServerConfig {
                id: server_id,
                transport,
                enabled: false,
                timeouts: None,
            },
            secrets,
        });
    }
    Ok(results)
}

/// Validates an [`McpServerConfig`] and normalises any passed one-time `secrets`
/// map into `(credential_target, raw_secret)` pairs plus updated `McpVarRef`s.
pub fn prepare_upsert(
    profile: Profile,
    mut config: McpServerConfig,
    secrets: Option<BTreeMap<String, String>>,
) -> Result<(McpServerConfig, Vec<(String, String)>), String> {
    config.id = validate_server_id(&config.id)?;
    let mut to_store = Vec::new();

    match &mut config.transport {
        McpTransport::Stdio { command, env, .. } => {
            if command.trim().is_empty() {
                return Err("stdio MCP server thiếu command".to_string());
            }
            for var in env.iter() {
                if var.name.trim().is_empty() {
                    return Err("tên biến env không được rỗng".to_string());
                }
                validate_credential_target(&var.credential)?;
            }
            if let Some(secret_map) = secrets {
                for (name, value) in secret_map {
                    let trimmed = name.trim().to_string();
                    if trimmed.is_empty() {
                        return Err("tên secret không được rỗng".to_string());
                    }
                    let target = derive_var_credential_target(profile, &config.id, &trimmed)?;
                    to_store.push((target.clone(), value));
                    if let Some(existing) = env
                        .iter_mut()
                        .find(|v| v.name.eq_ignore_ascii_case(&trimmed))
                    {
                        existing.credential = target;
                    } else {
                        env.push(McpVarRef {
                            name: trimmed,
                            credential: target,
                        });
                    }
                }
            }
        }
        McpTransport::Http { url, headers } => {
            validate_mcp_url_syntax(url)?;
            for header in headers.iter() {
                if header.name.trim().is_empty() {
                    return Err("tên header không được rỗng".to_string());
                }
                validate_credential_target(&header.credential)?;
            }
            if let Some(secret_map) = secrets {
                for (name, value) in secret_map {
                    let trimmed = name.trim().to_string();
                    if trimmed.is_empty() {
                        return Err("tên secret không được rỗng".to_string());
                    }
                    // Special key "pat" stores the PAT fallback under mcp.<id>.pat (SEC-G5-006).
                    if trimmed.eq_ignore_ascii_case("pat") {
                        let target =
                            super::naming::derive_pat_credential_target(profile, &config.id)?;
                        to_store.push((target, value));
                        continue;
                    }
                    let target = derive_var_credential_target(profile, &config.id, &trimmed)?;
                    to_store.push((target.clone(), value));
                    if let Some(existing) = headers
                        .iter_mut()
                        .find(|h| h.name.eq_ignore_ascii_case(&trimmed))
                    {
                        existing.credential = target;
                    } else {
                        headers.push(McpVarRef {
                            name: trimmed,
                            credential: target,
                        });
                    }
                }
            }
        }
    }

    Ok((config, to_store))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_creates_disabled_servers_and_extracts_secrets() {
        let json = r#"{
            "mcpServers": {
                "Local Echo": {
                    "command": "echo-mcp.exe",
                    "args": ["--verbose"],
                    "env": { "API_TOKEN": "super-secret-value-123" }
                },
                "GitHub": {
                    "url": "https://api.githubcopilot.com/mcp/",
                    "headers": { "Authorization": "Bearer ghp_secretvalue12345" }
                }
            }
        }"#;
        let imported = parse_mcp_import(Profile::Dev, json).unwrap();
        assert_eq!(imported.len(), 2);
        for item in &imported {
            assert!(!item.config.enabled, "imported servers must start disabled");
            let serialized = serde_json::to_string(&item.config).unwrap();
            assert!(!serialized.contains("super-secret-value-123"));
            assert!(!serialized.contains("ghp_secretvalue12345"));
        }
        let github = imported.iter().find(|i| i.config.id == "github").unwrap();
        assert_eq!(github.secrets.len(), 1);
        assert_eq!(
            github.secrets[0].0,
            "WindAgentV2.Dev/mcp.github.authorization"
        );
    }

    #[test]
    fn import_rejects_invalid_http_urls() {
        let json = r#"{
            "mcpServers": {
                "bad": { "url": "http://example.com/mcp" }
            }
        }"#;
        assert!(parse_mcp_import(Profile::Dev, json).is_err());
    }
}
