//! P09 — sandbox preflight evidence (moved from `wind-sandbox` at P09):
//! fail-closed semantics, explicit opt-in only and capability derivation.

use wind_contracts::tool::SideEffectClass;
use wind_security::sandbox::{SandboxCapabilities, SandboxConfig, SandboxProfile, SandboxService};

fn capabilities(appcontainer: bool) -> SandboxCapabilities {
    SandboxCapabilities::from_host("test", true, appcontainer)
}

#[test]
fn full_access_is_never_a_fallback() {
    let service = SandboxService::new(SandboxConfig::default(), capabilities(true)).unwrap();
    let mut request = service.evaluate(SandboxProfile::FullAccess, SideEffectClass::Process);
    assert!(!request.supported);
    request = service.evaluate(SandboxProfile::WorkspaceWrite, SideEffectClass::Process);
    assert!(request.supported);
    assert!(!request.plan.unwrap().network_allowed);
}

#[test]
fn network_restricted_fails_closed_without_os_isolation() {
    let service = SandboxService::new(SandboxConfig::default(), capabilities(false)).unwrap();
    assert!(!service.available_for(SandboxProfile::NetworkRestricted, SideEffectClass::Network));
    let service = SandboxService::new(SandboxConfig::default(), capabilities(true)).unwrap();
    assert!(service.available_for(SandboxProfile::NetworkRestricted, SideEffectClass::Network));
}

#[test]
fn required_process_isolation_fails_closed() {
    let config = SandboxConfig {
        require_process_isolation: true,
        ..SandboxConfig::default()
    };
    let service = SandboxService::new(config.clone(), capabilities(false)).unwrap();
    assert!(!service.available_for(SandboxProfile::WorkspaceWrite, SideEffectClass::Process));
    // Read-only file tools do not need process isolation.
    assert!(service.available_for(SandboxProfile::WorkspaceWrite, SideEffectClass::ReadOnly));
    let service = SandboxService::new(config, capabilities(true)).unwrap();
    assert!(service.available_for(SandboxProfile::WorkspaceWrite, SideEffectClass::Process));
}

#[test]
fn explicit_full_access_can_be_enabled() {
    let config = SandboxConfig {
        allow_full_access: true,
        default_profile: "full-access".to_string(),
        ..SandboxConfig::default()
    };
    let service = SandboxService::new(config, capabilities(false)).unwrap();
    assert!(service.available_for(SandboxProfile::FullAccess, SideEffectClass::Process));
}

#[test]
fn default_config_denies_process_without_appcontainer() {
    let service = SandboxService::new(SandboxConfig::default(), capabilities(false)).unwrap();
    assert!(!service.available_for(SandboxProfile::WorkspaceWrite, SideEffectClass::Process));
    assert!(!service.available_for(SandboxProfile::ReadOnly, SideEffectClass::Process));
    // File-only operations still use path authority.
    assert!(service.available_for(
        SandboxProfile::WorkspaceWrite,
        SideEffectClass::WorkspaceMutation
    ));
}

#[test]
fn os_isolation_is_only_claimed_when_appcontainer_is_in_the_plan() {
    let config = SandboxConfig {
        require_process_isolation: false,
        require_network_isolation: false,
        ..SandboxConfig::default()
    };
    let service = SandboxService::new(config, capabilities(false)).unwrap();
    let preflight = service.evaluate(SandboxProfile::WorkspaceWrite, SideEffectClass::Process);
    let plan = preflight.plan.unwrap();
    assert!(!plan.appcontainer_enforced());
    assert!(!plan.os_filesystem_isolation);

    let service = SandboxService::new(SandboxConfig::default(), capabilities(true)).unwrap();
    let preflight = service.evaluate(SandboxProfile::WorkspaceWrite, SideEffectClass::Process);
    let plan = preflight.plan.unwrap();
    assert!(plan.appcontainer_enforced());
    assert!(plan.os_filesystem_isolation);
}

#[test]
fn capability_model_mirrors_appcontainer_isolation() {
    let without = SandboxCapabilities::from_host("windows:x86_64", true, false);
    assert!(!without.network_isolation);
    assert!(!without.filesystem_isolation);
    let with = SandboxCapabilities::from_host("windows:x86_64", true, true);
    assert!(with.network_isolation);
    assert!(with.filesystem_isolation);
    assert_eq!(with.os, "windows:x86_64");
    assert!(with.process_tree_job_object);
}
