//! Capability catalog with version pinning (WA05.P1.T4).
//!
//! Tools are discovered by capability. Pinning a tool copies its definition, so
//! an adapter update that ships a new version cannot change the meaning of a
//! tool that a running task already pinned.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::contract::{ToolDefinition, TOOL_SCHEMA_VERSION};
use crate::error::IntegrationError;

/// One catalog row: a tool and the integration that owns it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CatalogEntry {
    pub capability: String,
    pub integration_id: String,
    pub tool: ToolDefinition,
    pub schema_version: u32,
}

impl CatalogEntry {
    pub fn qualified_id(&self) -> String {
        self.tool.qualified_id()
    }
}

/// A tool definition pinned to the version a task is allowed to use.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PinnedTool {
    pub tool: ToolDefinition,
    pub schema_version: u32,
    pub integration_id: String,
}

impl PinnedTool {
    pub fn qualified_id(&self) -> String {
        self.tool.qualified_id()
    }
}

/// In-memory discovery index. Deterministic: rows are ordered by capability,
/// then by qualified id.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ToolCatalog {
    entries: Vec<CatalogEntry>,
}

impl ToolCatalog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn entries(&self) -> &[CatalogEntry] {
        &self.entries
    }

    /// Admit a tool. Invalid manifests and duplicate qualified ids are rejected.
    pub fn register(
        &mut self,
        capability: impl Into<String>,
        integration_id: impl Into<String>,
        tool: ToolDefinition,
    ) -> Result<(), IntegrationError> {
        tool.validate()?;
        let qualified = tool.qualified_id();
        if self
            .entries
            .iter()
            .any(|entry| entry.qualified_id() == qualified)
        {
            return Err(IntegrationError::DuplicateTool { qualified });
        }
        self.entries.push(CatalogEntry {
            capability: capability.into(),
            integration_id: integration_id.into(),
            tool,
            schema_version: TOOL_SCHEMA_VERSION,
        });
        self.entries.sort_by(|a, b| {
            (&a.capability, a.qualified_id()).cmp(&(&b.capability, b.qualified_id()))
        });
        Ok(())
    }

    pub fn by_capability(&self, capability: &str) -> Vec<&CatalogEntry> {
        self.entries
            .iter()
            .filter(|entry| entry.capability == capability)
            .collect()
    }

    pub fn find(&self, name: &str, version: u32) -> Option<&CatalogEntry> {
        self.entries
            .iter()
            .find(|entry| entry.tool.name == name && entry.tool.version == version)
    }

    /// Copy a tool out of the catalog so a later adapter update cannot mutate it.
    pub fn pin(&self, name: &str, version: u32) -> Result<PinnedTool, IntegrationError> {
        let entry = self
            .find(name, version)
            .ok_or_else(|| IntegrationError::UnknownTool {
                name: name.to_string(),
                version,
            })?;
        Ok(PinnedTool {
            tool: entry.tool.clone(),
            schema_version: entry.schema_version,
            integration_id: entry.integration_id.clone(),
        })
    }

    /// Addressable tools grouped by capability, for discovery UIs.
    pub fn by_capability_index(&self) -> BTreeMap<String, Vec<String>> {
        let mut index: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for entry in &self.entries {
            index
                .entry(entry.capability.clone())
                .or_default()
                .push(entry.qualified_id());
        }
        index
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures;

    #[test]
    fn registration_rejects_duplicates_and_invalid_manifests() {
        let mut catalog = ToolCatalog::new();
        catalog
            .register("browser", "browser", fixtures::read_only_tool())
            .unwrap();
        assert!(matches!(
            catalog.register("browser", "browser", fixtures::read_only_tool()),
            Err(IntegrationError::DuplicateTool { .. })
        ));
        assert!(catalog
            .register("browser", "browser", fixtures::invalid_tool())
            .is_err());
    }

    #[test]
    fn pinning_is_isolated_from_later_updates() {
        let mut catalog = ToolCatalog::new();
        catalog
            .register("browser", "browser", fixtures::read_only_tool())
            .unwrap();
        let pinned = catalog.pin("browser.observe", 1).unwrap();
        let mut upgraded = fixtures::read_only_tool();
        upgraded.version = 2;
        upgraded.description = "changed".to_string();
        // Registering v2 does not touch the pinned v1 copy.
        catalog.register("browser", "browser", upgraded).unwrap();
        assert_eq!(pinned.tool.version, 1);
        assert_ne!(pinned.tool.description, "changed");
        assert_eq!(catalog.len(), 2);
    }

    #[test]
    fn discovery_is_grouped_and_sorted() {
        let mut catalog = ToolCatalog::new();
        catalog
            .register("browser", "browser", fixtures::read_only_tool())
            .unwrap();
        catalog
            .register("desktop", "desktop", fixtures::idempotent_tool())
            .unwrap();
        let index = catalog.by_capability_index();
        assert_eq!(index.keys().collect::<Vec<_>>(), vec!["browser", "desktop"]);
        assert_eq!(catalog.by_capability("browser").len(), 1);
        assert!(matches!(
            catalog.pin("missing", 1),
            Err(IntegrationError::UnknownTool { .. })
        ));
    }
}
