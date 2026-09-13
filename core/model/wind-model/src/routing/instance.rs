//! Provider-instance selection (moved from the gateway at P05).

use crate::application::config::ProviderInstanceConfig;
use crate::catalog::{ResolvedModel, StaticModelCatalog};
use std::collections::BTreeMap;

/// Resolve the instance that owns a model. Exact pins win over alias
/// resolution so two instances sharing an alias never shadow each other.
pub fn select_instance<'a>(
    instances: &'a BTreeMap<String, ProviderInstanceConfig>,
    catalog: &StaticModelCatalog,
    requested: &str,
    resolved: &ResolvedModel,
) -> Option<&'a ProviderInstanceConfig> {
    if let Some(instance) = instances
        .values()
        .find(|instance| instance.model_id == requested)
    {
        return Some(instance);
    }
    if let Some(instance) = instances
        .values()
        .find(|instance| instance.model_id == resolved.model.model_id)
    {
        return Some(instance);
    }
    for instance in instances.values() {
        if let Ok(instance_model) = catalog.resolve(&instance.model_id) {
            if instance_model.model.model_id == resolved.model.model_id {
                return Some(instance);
            }
        }
    }
    None
}
