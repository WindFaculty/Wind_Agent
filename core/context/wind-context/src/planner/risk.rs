//! P18.2 risk model: structured dimensions, never a free-form score.
//!
//! ```text
//! blast_radius state_mutation persistence external_interface
//! concurrency  security       migration
//! ```
//!
//! A high-risk task requires mandatory L1 verification (P18.2/P18 exit gate);
//! the profile is derived from the task intent, the routing targets and the
//! task words — deterministically.

use crate::planner::intent::TaskIntent;
use crate::planner::scope::ScopeLevel;

/// Severity of one risk dimension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum RiskLevel {
    #[default]
    Low,
    Medium,
    High,
}

impl RiskLevel {
    pub const ALL: [Self; 3] = [Self::Low, Self::Medium, Self::High];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|level| level.as_str() == value)
    }
}

/// The fixed risk dimensions (P18.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RiskDimension {
    BlastRadius,
    StateMutation,
    Persistence,
    ExternalInterface,
    Concurrency,
    Security,
    Migration,
}

impl RiskDimension {
    pub const ALL: [Self; 7] = [
        Self::BlastRadius,
        Self::StateMutation,
        Self::Persistence,
        Self::ExternalInterface,
        Self::Concurrency,
        Self::Security,
        Self::Migration,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BlastRadius => "blast_radius",
            Self::StateMutation => "state_mutation",
            Self::Persistence => "persistence",
            Self::ExternalInterface => "external_interface",
            Self::Concurrency => "concurrency",
            Self::Security => "security",
            Self::Migration => "migration",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|dimension| dimension.as_str() == value)
    }
}

/// P18.2: the structured risk of one task. Per-dimension levels instead of a
/// single float, so the planner can act on *why* a task is risky.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RiskProfile {
    pub blast_radius: RiskLevel,
    pub state_mutation: RiskLevel,
    pub persistence: RiskLevel,
    pub external_interface: RiskLevel,
    pub concurrency: RiskLevel,
    pub security: RiskLevel,
    pub migration: RiskLevel,
}

impl RiskProfile {
    pub const fn low() -> Self {
        Self {
            blast_radius: RiskLevel::Low,
            state_mutation: RiskLevel::Low,
            persistence: RiskLevel::Low,
            external_interface: RiskLevel::Low,
            concurrency: RiskLevel::Low,
            security: RiskLevel::Low,
            migration: RiskLevel::Low,
        }
    }

    pub const fn dimension(&self, dimension: RiskDimension) -> RiskLevel {
        match dimension {
            RiskDimension::BlastRadius => self.blast_radius,
            RiskDimension::StateMutation => self.state_mutation,
            RiskDimension::Persistence => self.persistence,
            RiskDimension::ExternalInterface => self.external_interface,
            RiskDimension::Concurrency => self.concurrency,
            RiskDimension::Security => self.security,
            RiskDimension::Migration => self.migration,
        }
    }

    /// The maximum dimension level. At least `Medium` when any dimension
    /// reports a level.
    pub fn severity(&self) -> RiskLevel {
        RiskDimension::ALL
            .iter()
            .map(|dimension| self.dimension(*dimension))
            .max()
            .unwrap_or(RiskLevel::Low)
    }

    /// Dimensions at or above `Medium`, in fixed dimension order.
    pub fn raised(&self) -> Vec<RiskDimension> {
        RiskDimension::ALL
            .iter()
            .copied()
            .filter(|dimension| self.dimension(*dimension) >= RiskLevel::Medium)
            .collect()
    }

    /// P18.2/P18.3: a high-risk task may never complete without targeted L1
    /// verification.
    pub fn requires_l1_verification(&self) -> bool {
        self.severity() == RiskLevel::High
    }
}

/// Everything the risk model reads. Targets are already resolved by the
/// analyzer; this struct is fact-in, profile-out.
#[derive(Debug, Clone, Copy)]
pub struct RiskSignals<'a> {
    pub intent: TaskIntent,
    pub scope: ScopeLevel,
    pub tokens: &'a [String],
    /// Normalized target paths (files and directories).
    pub paths: &'a [String],
    /// True when a target is documentation only.
    pub documentation_only: bool,
}

/// P18.2: derive the risk profile from intent, scope, task words and target
/// paths. No LLM score participates.
pub fn derive_risk(signals: &RiskSignals<'_>) -> RiskProfile {
    let matches = |words: &[&str]| {
        signals
            .tokens
            .iter()
            .any(|token| words.contains(&token.as_str()))
    };
    let path_matches = |parts: &[&str]| {
        signals.paths.iter().any(|path| {
            let path = path.to_ascii_lowercase();
            parts.iter().any(|part| path.contains(part))
        })
    };

    let persistence = if matches(&[
        "persistence",
        "persist",
        "sqlite",
        "database",
        "migration",
        "schema",
        "store",
        "repository",
        "durable",
        "lưu",
    ]) || path_matches(&[
        "persistence/",
        "/store",
        "repository",
        "migration",
        "schema",
    ]) {
        RiskLevel::High
    } else {
        RiskLevel::Low
    };

    let concurrency = if matches(&[
        "concurrency",
        "concurrent",
        "race",
        "atomic",
        "cas",
        "lock",
        "deadlock",
        "thread",
        "async",
        "parallel",
    ]) || path_matches(&["lock", "atomic", "concurrency"])
    {
        RiskLevel::High
    } else {
        RiskLevel::Low
    };

    let external_interface = if matches(&[
        "port",
        "interface",
        "trait",
        "contract",
        "schema",
        "protocol",
        "api",
        "event",
        "wire",
        "cli",
    ]) || path_matches(&["/ports/", "schema", "protocol", "contract"])
    {
        RiskLevel::High
    } else {
        RiskLevel::Low
    };

    let security = if matches(&[
        "security",
        "protected",
        "permission",
        "approval",
        "sandbox",
        "policy",
        "credential",
        "secret",
        "auth",
        "acl",
        "bảo",
    ]) || path_matches(&[
        "security",
        "policy",
        "approval",
        "sandbox",
        "credential",
        "secret",
    ]) {
        RiskLevel::High
    } else {
        RiskLevel::Low
    };

    let migration = if matches(&["migration", "migrate", "upgrade", "cutover", "backfill"])
        || path_matches(&["migration"])
    {
        RiskLevel::High
    } else {
        RiskLevel::Low
    };

    let blast_radius = match signals.scope {
        ScopeLevel::CrossSystem | ScopeLevel::Subsystem => RiskLevel::High,
        ScopeLevel::Component => RiskLevel::Medium,
        ScopeLevel::File | ScopeLevel::Symbol => RiskLevel::Low,
    };

    let state_mutation = if !signals.intent.mutates() || signals.documentation_only {
        RiskLevel::Low
    } else {
        // Mutating source code is at least Medium; persistent or concurrent
        // state raises it to High.
        let mut level = RiskLevel::Medium;
        if persistence == RiskLevel::High || concurrency == RiskLevel::High {
            level = RiskLevel::High;
        }
        level
    };

    RiskProfile {
        blast_radius,
        state_mutation,
        persistence,
        external_interface,
        concurrency,
        security,
        migration,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::planner::architecture::tokens;

    fn profile(
        intent: TaskIntent,
        scope: ScopeLevel,
        text: &str,
        paths: &[String],
        documentation_only: bool,
    ) -> RiskProfile {
        let tokens = tokens(text);
        derive_risk(&RiskSignals {
            intent,
            scope,
            tokens: &tokens,
            paths,
            documentation_only,
        })
    }

    #[test]
    fn readme_typo_is_low_risk() {
        let paths = vec!["README.md".to_string()];
        let profile = profile(
            TaskIntent::Fix,
            ScopeLevel::File,
            "fix README typo",
            &paths,
            true,
        );
        assert_eq!(profile.severity(), RiskLevel::Low);
        assert!(!profile.requires_l1_verification());
    }

    #[test]
    fn persistence_and_concurrency_raise_the_profile() {
        let paths = vec!["core/session/wind-session/src/recovery/coordinator.rs".to_string()];
        let profile = profile(
            TaskIntent::Fix,
            ScopeLevel::Subsystem,
            "fix CAS race in the durable turn repository",
            &paths,
            false,
        );
        assert_eq!(profile.persistence, RiskLevel::High);
        assert_eq!(profile.concurrency, RiskLevel::High);
        assert_eq!(profile.state_mutation, RiskLevel::High);
        assert_eq!(profile.blast_radius, RiskLevel::High);
        assert_eq!(profile.severity(), RiskLevel::High);
        assert!(profile.requires_l1_verification());
    }

    #[test]
    fn protected_paths_are_a_security_dimension() {
        let paths = vec!["core/security/wind-security/src/policy/engine.rs".to_string()];
        let profile = profile(
            TaskIntent::Fix,
            ScopeLevel::Component,
            "protected file was written",
            &paths,
            false,
        );
        assert_eq!(profile.security, RiskLevel::High);
        assert_eq!(profile.severity(), RiskLevel::High);
    }

    #[test]
    fn raised_dimensions_are_in_fixed_order() {
        let paths = vec!["core/model/wind-model/src/ports/provider_port.rs".to_string()];
        let profile = profile(
            TaskIntent::Refactor,
            ScopeLevel::File,
            "refactor the provider port",
            &paths,
            false,
        );
        assert_eq!(
            profile.raised(),
            vec![
                RiskDimension::StateMutation,
                RiskDimension::ExternalInterface
            ]
        );
        assert_eq!(
            RiskDimension::parse("blast_radius"),
            Some(RiskDimension::BlastRadius)
        );
    }

    #[test]
    fn understanding_never_mutates_state() {
        let paths = Vec::new();
        let profile = profile(
            TaskIntent::Understand,
            ScopeLevel::CrossSystem,
            "explain the whole flow",
            &paths,
            false,
        );
        assert_eq!(profile.state_mutation, RiskLevel::Low);
        assert_eq!(profile.blast_radius, RiskLevel::High);
    }
}
