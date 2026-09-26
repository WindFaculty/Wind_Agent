//! Integrations discovery view (WA05.P5.T1).
//!
//! Shows what the host detected — version, health, supported operations and
//! permissions — without dumping the whole tool catalog into every model
//! request. When the host has no integration data the view is explicitly
//! unavailable instead of inventing entries.

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum IntegrationHealth {
    Detected,
    Healthy,
    Degraded,
    Unavailable,
}

impl IntegrationHealth {
    pub fn as_str(self) -> &'static str {
        match self {
            IntegrationHealth::Detected => "detected",
            IntegrationHealth::Healthy => "healthy",
            IntegrationHealth::Degraded => "degraded",
            IntegrationHealth::Unavailable => "unavailable",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IntegrationStatus {
    pub integration_id: String,
    pub capability: String,
    pub version: String,
    pub health: IntegrationHealth,
    pub supported_operations: Vec<String>,
    pub permissions: Vec<String>,
    pub degraded_reason: Option<String>,
}

impl IntegrationStatus {
    pub fn new(
        integration_id: impl Into<String>,
        capability: impl Into<String>,
        version: impl Into<String>,
        health: IntegrationHealth,
    ) -> Self {
        Self {
            integration_id: integration_id.into(),
            capability: capability.into(),
            version: version.into(),
            health,
            supported_operations: Vec::new(),
            permissions: Vec::new(),
            degraded_reason: None,
        }
    }

    pub fn with_operations(mut self, operations: &[&str]) -> Self {
        self.supported_operations = operations.iter().map(|op| op.to_string()).collect();
        self
    }

    pub fn with_permissions(mut self, permissions: &[&str]) -> Self {
        self.permissions = permissions.iter().map(|item| item.to_string()).collect();
        self
    }

    pub fn degraded(mut self, reason: impl Into<String>) -> Self {
        self.health = IntegrationHealth::Degraded;
        self.degraded_reason = Some(reason.into());
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IntegrationsView {
    pub available: bool,
    pub note: String,
    pub integrations: Vec<IntegrationStatus>,
}

impl IntegrationsView {
    /// Honest default before the host exposes integration discovery.
    pub fn unavailable() -> Self {
        Self {
            available: false,
            note: "integration discovery is not exposed by the control API yet".to_string(),
            integrations: Vec::new(),
        }
    }

    pub fn from_statuses(integrations: Vec<IntegrationStatus>) -> Self {
        Self {
            available: true,
            note: String::new(),
            integrations,
        }
    }

    pub fn healthy_count(&self) -> usize {
        self.integrations
            .iter()
            .filter(|status| status.health == IntegrationHealth::Healthy)
            .count()
    }

    pub fn degraded_count(&self) -> usize {
        self.integrations
            .iter()
            .filter(|status| status.health == IntegrationHealth::Degraded)
            .count()
    }

    /// Operations for one capability only — never the whole catalog.
    pub fn operations_for(&self, capability: &str) -> Vec<&str> {
        self.integrations
            .iter()
            .filter(|status| status.capability == capability)
            .flat_map(|status| status.supported_operations.iter().map(String::as_str))
            .collect()
    }

    pub fn summary(&self) -> String {
        if !self.available {
            return self.note.clone();
        }
        format!(
            "{} integrations ({} healthy, {} degraded)",
            self.integrations.len(),
            self.healthy_count(),
            self.degraded_count()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn healthy() -> IntegrationStatus {
        IntegrationStatus::new("browser", "browser", "1.0.0", IntegrationHealth::Healthy)
            .with_operations(&["browser.navigate", "browser.observe"])
            .with_permissions(&["browser.read"])
    }

    #[test]
    fn unavailable_view_is_explicit() {
        let view = IntegrationsView::unavailable();
        assert!(!view.available);
        assert!(!view.summary().is_empty());
        assert!(view.operations_for("browser").is_empty());
    }

    #[test]
    fn healthy_and_degraded_are_counted() {
        let view = IntegrationsView::from_statuses(vec![
            healthy(),
            IntegrationStatus::new("desktop", "desktop", "1.0.0", IntegrationHealth::Healthy)
                .degraded("no accessibility bridge"),
        ]);
        assert!(view.available);
        assert_eq!(view.healthy_count(), 1);
        assert_eq!(view.degraded_count(), 1);
        assert!(view.summary().contains("2 integrations"));
    }

    #[test]
    fn operations_are_scoped_to_a_capability() {
        let view = IntegrationsView::from_statuses(vec![healthy()]);
        assert_eq!(
            view.operations_for("browser"),
            vec!["browser.navigate", "browser.observe"]
        );
        assert!(view.operations_for("desktop").is_empty());
    }
}
