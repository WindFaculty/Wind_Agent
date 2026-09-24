use std::path::Path;
use std::sync::Arc;

use wind_security::{default_registry, CapabilityBroker, FilePolicy, NetworkPolicy};

use crate::production::ProductionError;

pub(crate) fn build_network_broker(
    db_path: &Path,
) -> Result<Arc<CapabilityBroker>, ProductionError> {
    let root = db_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let audit_dir = root.join(".windagent").join("audit");
    CapabilityBroker::with_persistence(
        FilePolicy::for_workspace(root),
        default_registry(root),
        NetworkPolicy::default_providers(),
        &audit_dir,
    )
    .map(Arc::new)
    .map_err(|error| ProductionError::Validation(format!("network broker unavailable: {error}")))
}
