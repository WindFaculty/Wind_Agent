//! Adding, removing and signing in to MCP servers.

use std::collections::BTreeMap;
use std::sync::Arc;

use windagent_extension_api::{McpServerConfig, McpServerState, McpServerView, McpTransport};
use windagent_types::ErrorCode;

use super::{import, oauth};
use crate::{Extension, McpServersChange};

impl Extension {
    pub async fn list_mcp_servers(&self) -> Vec<McpServerView> {
        self.mcp.list_views().await
    }

    /// Adds or replaces one server; its secrets go to the credential store and
    /// never into the settings.
    pub async fn put_mcp_server(
        &self,
        server: McpServerConfig,
        secrets: Option<BTreeMap<String, String>>,
    ) -> Result<String, ErrorCode> {
        let _changing = self.mcp_changes.lock().await;
        let (config, secrets) = import::prepare_upsert(self.profile, server, secrets)
            .map_err(|_| ErrorCode::InvalidParams)?;
        self.store_secrets(&secrets)?;
        let id = config.id.clone();
        self.host
            .change_mcp_servers(McpServersChange::Put(vec![config]))
            .await?;
        Ok(id)
    }

    /// Adds the servers of a pasted configuration, switched off.
    pub async fn import_mcp_servers(&self, config_json: &str) -> Result<Vec<String>, ErrorCode> {
        let _changing = self.mcp_changes.lock().await;
        let imported = import::parse_mcp_import(self.profile, config_json)
            .map_err(|_| ErrorCode::InvalidParams)?;
        for server in &imported {
            self.store_secrets(&server.secrets)?;
        }
        let servers: Vec<McpServerConfig> =
            imported.into_iter().map(|server| server.config).collect();
        let ids = servers.iter().map(|server| server.id.clone()).collect();
        self.host
            .change_mcp_servers(McpServersChange::Put(servers))
            .await?;
        Ok(ids)
    }

    /// Removes a server with every secret stored for it. What the user always
    /// allowed stays remembered (SEC-G5-004).
    pub async fn remove_mcp_server(&self, server_id: &str) -> Result<(), ErrorCode> {
        let _changing = self.mcp_changes.lock().await;
        let removed = self
            .host
            .mcp_servers()
            .into_iter()
            .find(|server| server.id == server_id)
            .ok_or(ErrorCode::NotFound)?;
        self.host
            .change_mcp_servers(McpServersChange::Remove(removed.id.clone()))
            .await?;
        let declared = match &removed.transport {
            McpTransport::Stdio { env, .. } => env,
            McpTransport::Http { headers, .. } => headers,
        };
        for variable in declared {
            let _ = self.credentials.delete(&variable.credential);
        }
        let _ = oauth::clear_server_auth_credentials(
            self.profile,
            &removed.id,
            self.credentials.as_ref(),
        );
        Ok(())
    }

    /// Opens the sign-in page of a server; the server connects when it is done.
    pub async fn log_in_to_mcp_server(&self, server_id: &str) -> Result<bool, ErrorCode> {
        self.mcp.start_login(server_id).await
    }

    pub async fn log_out_of_mcp_server(&self, server_id: &str) -> Result<(), ErrorCode> {
        self.mcp.logout(server_id).await?;
        self.host.refresh_mcp_sessions().await;
        Ok(())
    }

    pub async fn restart_mcp_server(&self, server_id: &str) -> Result<McpServerState, ErrorCode> {
        let host = Arc::clone(&self.host);
        let state = self
            .mcp
            .restart_server(server_id, async move { host.refresh_mcp_sessions().await })
            .await?;
        self.host.refresh_mcp_sessions().await;
        Ok(state)
    }

    fn store_secrets(&self, secrets: &[(String, String)]) -> Result<(), ErrorCode> {
        for (target, value) in secrets {
            self.credentials
                .write(target, value)
                .map_err(|_| ErrorCode::Internal)?;
        }
        Ok(())
    }
}
