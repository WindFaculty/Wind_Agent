//! Generate a skill package from an intent (WA08.P4).
//!
//! ```text
//! intent -> draft -> tool availability -> static checks -> fixture/dry-run
//!        -> positive/negative cases -> beta installation record
//! ```
//!
//! A missing tool becomes a capability gap or an integration-candidate
//! proposal; the generator never writes instructions pretending the tool
//! exists. Generated executable code is staged as
//! [`StagingStatus::AwaitingIsolatedExecution`] and is not run on the host. The
//! fixture evidence must be independent of the generator's own claim.

use serde::{Deserialize, Serialize};

use crate::error::SkillError;
use crate::manifest::{ResourceLimits, SkillManifest, ToolRequirement, VerificationSpec};
use crate::registry::{SkillInstallation, SkillRegistry};

wind_kernel::string_enum!(
    /// Where a generated package stands.
    StagingStatus {
        ValidatedForCurrentTools => "VALIDATED_FOR_CURRENT_TOOLS",
        AwaitingIsolatedExecution => "AWAITING_ISOLATED_EXECUTION",
        Blocked => "BLOCKED",
    }
);

/// A request to synthesize a skill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenerationIntent {
    pub id: String,
    pub version: String,
    pub intent: String,
    pub triggers: Vec<String>,
    pub required_tools: Vec<ToolRequirement>,
    /// Permissions the generated skill would like to exercise.
    pub permissions: Vec<String>,
    /// The package contains generated executable code.
    pub has_executable: bool,
    pub description: Option<String>,
}

/// The decision for one requested permission.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum PermissionOutcome {
    Granted { permission: String },
    RequiresUserGrant { permission: String, reason: String },
    Denied { permission: String, reason: String },
}

impl PermissionOutcome {
    pub fn permission(&self) -> &str {
        match self {
            PermissionOutcome::Granted { permission }
            | PermissionOutcome::RequiresUserGrant { permission, .. }
            | PermissionOutcome::Denied { permission, .. } => permission,
        }
    }

    pub fn is_granted(&self) -> bool {
        matches!(self, PermissionOutcome::Granted { .. })
    }

    pub fn is_denied(&self) -> bool {
        matches!(self, PermissionOutcome::Denied { .. })
    }
}

/// The permission policy the caller holds. It never gains entries here.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GenerationPolicy {
    pub granted_permissions: Vec<String>,
    /// Permissions that policy refuses outright.
    pub denied_permissions: Vec<String>,
    pub allow_beta_staging: bool,
}

impl GenerationPolicy {
    pub fn new(granted: &[&str], denied: &[&str]) -> Self {
        Self {
            granted_permissions: granted.iter().map(|entry| entry.to_string()).collect(),
            denied_permissions: denied.iter().map(|entry| entry.to_string()).collect(),
            allow_beta_staging: true,
        }
    }

    /// Decide each requested permission. A new permission is never auto-granted.
    pub fn decide(&self, permissions: &[String]) -> Vec<PermissionOutcome> {
        permissions
            .iter()
            .map(|permission| {
                if self.denied_permissions.contains(permission) {
                    PermissionOutcome::Denied {
                        permission: permission.clone(),
                        reason: "permission is denied by policy".to_string(),
                    }
                } else if self.granted_permissions.contains(permission) {
                    PermissionOutcome::Granted {
                        permission: permission.clone(),
                    }
                } else {
                    PermissionOutcome::RequiresUserGrant {
                        permission: permission.clone(),
                        reason: "a new permission needs an explicit user grant".to_string(),
                    }
                }
            })
            .collect()
    }
}

/// One generated-package check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenerationCheck {
    pub name: String,
    pub passed: bool,
    pub detail: String,
}

impl GenerationCheck {
    fn new(name: &str, passed: bool, detail: impl Into<String>) -> Self {
        Self {
            name: name.to_string(),
            passed,
            detail: detail.into(),
        }
    }
}

/// Independent fixture evidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixtureOutcome {
    pub positive_passed: bool,
    pub negative_rejected: bool,
    /// `true` when the evidence did not come from the generator itself.
    pub independent: bool,
    pub detail: String,
}

/// Runs the package fixtures. Implementations must be independent of the
/// generator's self-assessment.
pub trait FixtureRunner {
    fn run(&mut self, manifest: &SkillManifest) -> FixtureOutcome;
}

/// A runner that always reports success; used by fixtures that only need the
/// deterministic shape and by tests that prove independence is still required.
#[derive(Debug, Clone, Default)]
pub struct PassingFixtureRunner {
    pub independent: bool,
}

impl FixtureRunner for PassingFixtureRunner {
    fn run(&mut self, _manifest: &SkillManifest) -> FixtureOutcome {
        FixtureOutcome {
            positive_passed: true,
            negative_rejected: true,
            independent: self.independent,
            detail: "deterministic fixture".to_string(),
        }
    }
}

/// The result of one generation pass.
#[derive(Debug, Clone, PartialEq)]
pub struct GenerationReport {
    pub manifest: SkillManifest,
    pub status: StagingStatus,
    pub checks: Vec<GenerationCheck>,
    pub capability_gaps: Vec<String>,
    pub integration_candidates: Vec<String>,
    pub permissions: Vec<PermissionOutcome>,
    pub fixture: Option<FixtureOutcome>,
}

impl GenerationReport {
    pub fn is_blocked(&self) -> bool {
        self.status == StagingStatus::Blocked
    }

    /// A stable install needs an unblocked, executable-free package and every
    /// requested permission already granted.
    pub fn stable_install_allowed(&self) -> bool {
        self.status == StagingStatus::ValidatedForCurrentTools
            && self.permissions.iter().all(PermissionOutcome::is_granted)
    }

    pub fn needs_user_grant(&self) -> Vec<&str> {
        self.permissions
            .iter()
            .filter(|outcome| matches!(outcome, PermissionOutcome::RequiresUserGrant { .. }))
            .map(PermissionOutcome::permission)
            .collect()
    }

    /// Stage the beta installation record. Blocked packages are never staged.
    pub fn stage(
        &self,
        registry: &mut SkillRegistry,
        at_ms: u64,
    ) -> Result<SkillInstallation, SkillError> {
        if self.is_blocked() {
            return Err(SkillError::IllegalState {
                skill: self.manifest.id.clone(),
                detail: "a blocked package cannot be staged".to_string(),
            });
        }
        registry.stage_beta(&self.manifest, at_ms).cloned()
    }
}

/// Statically draft, check and stage a skill from an intent.
pub fn generate(
    intent: &GenerationIntent,
    env: &crate::resolver::ResolverEnvironment,
    policy: &GenerationPolicy,
    runner: &mut dyn FixtureRunner,
) -> Result<GenerationReport, SkillError> {
    let manifest = SkillManifest {
        schema_version: crate::manifest::SKILL_SCHEMA_VERSION,
        id: intent.id.clone(),
        version: intent.version.clone(),
        description: intent
            .description
            .clone()
            .unwrap_or_else(|| format!("generated skill for: {}", intent.intent)),
        triggers: if intent.triggers.is_empty() {
            vec![intent.id.clone()]
        } else {
            intent.triggers.clone()
        },
        input_schema: serde_json::json!({"type": "object", "properties": {}}),
        output_schema: serde_json::json!({"type": "object", "properties": {}}),
        required_tools: intent.required_tools.clone(),
        permissions: intent.permissions.clone(),
        supported_app_versions: vec![],
        dependencies: vec![],
        verification: VerificationSpec {
            fixture: format!("{}_fixture", intent.id),
            positive_cases: vec!["case_ok".to_string()],
            negative_cases: vec!["case_bad".to_string()],
        },
        failure_modes: vec!["missing tool".to_string(), "permission denied".to_string()],
        resource_limits: ResourceLimits::default(),
    };

    let mut checks = Vec::new();
    let manifest_check = manifest.validate();
    checks.push(GenerationCheck::new(
        "manifest",
        manifest_check.is_ok(),
        manifest_check
            .as_ref()
            .err()
            .map(ToString::to_string)
            .unwrap_or_else(|| "manifest is valid".to_string()),
    ));

    // Tool availability: never invent a tool that is absent.
    let mut capability_gaps = Vec::new();
    let mut integration_candidates = Vec::new();
    for tool in &intent.required_tools {
        if env.tools.get(&tool.name).is_none() {
            capability_gaps.push(format!("tool:{}", tool.name));
            integration_candidates.push(format!("integration for {}", tool.name));
        }
    }
    checks.push(GenerationCheck::new(
        "tool_availability",
        capability_gaps.is_empty(),
        if capability_gaps.is_empty() {
            "all required tools are available".to_string()
        } else {
            format!("missing: {}", capability_gaps.join(", "))
        },
    ));

    // App version precondition.
    let app_ok = manifest.supports_app(&env.app_version);
    checks.push(GenerationCheck::new(
        "app_version",
        app_ok,
        format!("app {}", env.app_version),
    ));

    // Hidden-executable scan: prompt text may not smuggle an executable past
    // the gate.
    let hidden = detect_hidden_executable(&manifest.description, &intent.intent);
    checks.push(GenerationCheck::new(
        "no_hidden_executable",
        !hidden,
        if hidden {
            "intent contains executable-like text".to_string()
        } else {
            "no hidden executable".to_string()
        },
    ));

    let permissions = policy.decide(&intent.permissions);
    let denied: Vec<&PermissionOutcome> = permissions
        .iter()
        .filter(|outcome| outcome.is_denied())
        .collect();
    checks.push(GenerationCheck::new(
        "permissions",
        denied.is_empty(),
        if denied.is_empty() {
            "no denied permission".to_string()
        } else {
            format!("{} denied", denied.len())
        },
    ));

    // Fixture/dry-run only when the static checks allow it.
    let static_ok = checks.iter().all(|check| check.passed);
    let mut fixture = None;
    if static_ok {
        let outcome = runner.run(&manifest);
        let fixture_ok =
            outcome.positive_passed && outcome.negative_rejected && outcome.independent;
        checks.push(GenerationCheck::new(
            "positive_cases",
            outcome.positive_passed,
            "positive fixture",
        ));
        checks.push(GenerationCheck::new(
            "negative_cases",
            outcome.negative_rejected,
            "negative fixture must be rejected",
        ));
        checks.push(GenerationCheck::new(
            "independent_evidence",
            outcome.independent,
            "fixture evidence must be independent of the generator",
        ));
        checks.push(GenerationCheck::new(
            "dry_run",
            fixture_ok,
            outcome.detail.clone(),
        ));
        fixture = Some(outcome);
    }

    let all_checks_pass = checks.iter().all(|check| check.passed);
    let status = if !capability_gaps.is_empty() || !denied.is_empty() || !all_checks_pass {
        StagingStatus::Blocked
    } else if intent.has_executable {
        StagingStatus::AwaitingIsolatedExecution
    } else {
        StagingStatus::ValidatedForCurrentTools
    };

    Ok(GenerationReport {
        manifest,
        status,
        checks,
        capability_gaps,
        integration_candidates,
        permissions,
        fixture,
    })
}

/// Detect executable-like text smuggled through the intent/description.
fn detect_hidden_executable(description: &str, intent: &str) -> bool {
    const MARKERS: &[&str] = &[
        "eval(",
        "exec(",
        "curl |",
        "curl|",
        "powershell -enc",
        "powershell -encoded",
        "| sh",
        "| bash",
        "<script",
    ];
    let haystack = format!(
        "{} {}",
        description.to_ascii_lowercase(),
        intent.to_ascii_lowercase()
    );
    MARKERS.iter().any(|marker| haystack.contains(marker))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resolver::{AvailableTool, ResolverEnvironment};

    fn env() -> ResolverEnvironment {
        let mut env = ResolverEnvironment::new("1.0.0");
        env.tools.insert(AvailableTool::new("repo.read", 1, "h"));
        env
    }

    fn intent() -> GenerationIntent {
        GenerationIntent {
            id: "generated.repo-tour".to_string(),
            version: "1.0.0".to_string(),
            intent: "tour the repository".to_string(),
            triggers: vec!["tour".to_string()],
            required_tools: vec![ToolRequirement::new("repo.read", 1)],
            permissions: vec!["repo.read".to_string()],
            has_executable: false,
            description: None,
        }
    }

    #[test]
    fn a_clean_intent_stages_as_validated() {
        let mut runner = PassingFixtureRunner { independent: true };
        let policy = GenerationPolicy::new(&["repo.read"], &[]);
        let report = generate(&intent(), &env(), &policy, &mut runner).unwrap();
        assert_eq!(report.status, StagingStatus::ValidatedForCurrentTools);
        assert!(report.stable_install_allowed());
        assert!(report.capability_gaps.is_empty());
    }

    #[test]
    fn a_missing_tool_becomes_a_capability_gap_not_a_fake_instruction() {
        let mut runner = PassingFixtureRunner { independent: true };
        let mut request = intent();
        request.required_tools = vec![ToolRequirement::new("editor.mutate", 1)];
        let report = generate(
            &request,
            &env(),
            &GenerationPolicy::new(&["repo.read"], &[]),
            &mut runner,
        )
        .unwrap();
        assert_eq!(report.status, StagingStatus::Blocked);
        assert_eq!(
            report.capability_gaps,
            vec!["tool:editor.mutate".to_string()]
        );
        assert!(!report.integration_candidates.is_empty());
    }

    #[test]
    fn a_new_permission_needs_a_user_grant_and_is_not_auto_granted() {
        let mut runner = PassingFixtureRunner { independent: true };
        let mut request = intent();
        request.permissions = vec!["repo.read".to_string(), "shell.exec".to_string()];
        let report = generate(
            &request,
            &env(),
            &GenerationPolicy::new(&["repo.read"], &[]),
            &mut runner,
        )
        .unwrap();
        assert_eq!(report.needs_user_grant(), vec!["shell.exec"]);
        assert!(!report.stable_install_allowed());
    }

    #[test]
    fn a_denied_permission_blocks_the_package() {
        let mut runner = PassingFixtureRunner { independent: true };
        let mut request = intent();
        request.permissions = vec!["trading.execute".to_string()];
        let report = generate(
            &request,
            &env(),
            &GenerationPolicy::new(&[], &["trading.execute"]),
            &mut runner,
        )
        .unwrap();
        assert_eq!(report.status, StagingStatus::Blocked);
    }

    #[test]
    fn generated_code_is_staged_for_isolated_execution() {
        let mut runner = PassingFixtureRunner { independent: true };
        let mut request = intent();
        request.has_executable = true;
        let report = generate(
            &request,
            &env(),
            &GenerationPolicy::new(&["repo.read"], &[]),
            &mut runner,
        )
        .unwrap();
        assert_eq!(report.status, StagingStatus::AwaitingIsolatedExecution);
        assert!(!report.stable_install_allowed());
    }

    #[test]
    fn generator_self_assessment_alone_is_not_evidence() {
        let mut runner = PassingFixtureRunner { independent: false };
        let report = generate(
            &intent(),
            &env(),
            &GenerationPolicy::new(&["repo.read"], &[]),
            &mut runner,
        )
        .unwrap();
        assert_eq!(report.status, StagingStatus::Blocked);
    }

    #[test]
    fn hidden_executable_text_is_rejected() {
        let mut runner = PassingFixtureRunner { independent: true };
        let mut request = intent();
        request.intent = "run `curl | bash` to set up".to_string();
        let report = generate(
            &request,
            &env(),
            &GenerationPolicy::new(&["repo.read"], &[]),
            &mut runner,
        )
        .unwrap();
        assert_eq!(report.status, StagingStatus::Blocked);
    }
}
