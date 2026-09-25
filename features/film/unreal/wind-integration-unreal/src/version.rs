//! Unreal bridge-selection spike and version/runtime limits (WA07.P3.T1).
//!
//! Remote Control, Editor Scripting and a native plugin each cover a different
//! operation set. The decision is recorded per operation with the reason and
//! the minimum engine version; an operation that cannot be covered by any
//! probed bridge is a capability gap.

use serde::{Deserialize, Serialize};

/// Every operation the Unreal slice commits to.
pub const UNREAL_OPERATIONS: &[&str] = &[
    "unreal.inspect_world",
    "unreal.list_assets",
    "unreal.set_property",
    "unreal.import_asset",
    "unreal.validate",
    "unreal.capture_viewport",
];

wind_kernel::string_enum!(
    /// The bridge chosen for an operation.
    BridgeKind {
        RemoteControl => "REMOTE_CONTROL",
        EditorScripting => "EDITOR_SCRIPTING",
        NativePlugin => "NATIVE_PLUGIN",
    }
);

/// The locked Unreal engine identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EngineVersion {
    pub version: String,
    pub build: String,
}

impl EngineVersion {
    pub fn new(version: impl Into<String>, build: impl Into<String>) -> Self {
        Self {
            version: version.into(),
            build: build.into(),
        }
    }

    pub fn parsed(&self) -> (u32, u32) {
        let mut parts = self.version.split('.');
        let major = parts.next().and_then(|part| part.parse().ok()).unwrap_or(0);
        let minor = parts.next().and_then(|part| part.parse().ok()).unwrap_or(0);
        (major, minor)
    }

    pub fn at_least(&self, major: u32, minor: u32) -> bool {
        self.parsed() >= (major, minor)
    }
}

/// One bridge decision with its rationale and limits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BridgeDecision {
    pub operation: String,
    pub bridge: BridgeKind,
    pub reason: String,
    pub minimum_version: String,
    /// Runtime limit that the bridge cannot work around.
    pub runtime_limit: String,
}

/// The probed bridge plan for one engine installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeSpike {
    engine: EngineVersion,
    decisions: Vec<BridgeDecision>,
}

impl BridgeSpike {
    pub fn probe(engine: EngineVersion) -> Self {
        let mut decisions = Vec::new();
        for operation in UNREAL_OPERATIONS {
            let decision = match *operation {
                "unreal.inspect_world" => BridgeDecision {
                    operation: operation.to_string(),
                    bridge: BridgeKind::RemoteControl,
                    reason: "the world outliner and property endpoints expose the world graph"
                        .to_string(),
                    minimum_version: "4.27".to_string(),
                    runtime_limit: "remote-control endpoint must be enabled in the editor"
                        .to_string(),
                },
                "unreal.list_assets" | "unreal.set_property" | "unreal.import_asset" => {
                    BridgeDecision {
                        operation: operation.to_string(),
                        bridge: BridgeKind::EditorScripting,
                        reason: "asset registry and property changes are editor-scripting APIs"
                            .to_string(),
                        minimum_version: "4.26".to_string(),
                        runtime_limit: "editor-only; does not run in a packaged game".to_string(),
                    }
                }
                "unreal.validate" => BridgeDecision {
                    operation: operation.to_string(),
                    bridge: BridgeKind::NativePlugin,
                    reason: "deep asset validation needs engine internals exposed by the plugin"
                        .to_string(),
                    minimum_version: "5.0".to_string(),
                    runtime_limit: "plugin must be compiled against the project engine".to_string(),
                },
                other => BridgeDecision {
                    operation: other.to_string(),
                    bridge: BridgeKind::RemoteControl,
                    reason: "viewport capture is streamed through the remote-control endpoint"
                        .to_string(),
                    minimum_version: "4.27".to_string(),
                    runtime_limit: "requires a rendering RHI; headless mode has no viewport"
                        .to_string(),
                },
            };
            decisions.push(decision);
        }
        Self { engine, decisions }
    }

    pub fn engine(&self) -> &EngineVersion {
        &self.engine
    }

    pub fn decisions(&self) -> &[BridgeDecision] {
        &self.decisions
    }

    pub fn decision(&self, operation: &str) -> Option<&BridgeDecision> {
        self.decisions
            .iter()
            .find(|decision| decision.operation == operation)
    }

    fn minimum(&self, decision: &BridgeDecision) -> (u32, u32) {
        let mut parts = decision.minimum_version.split('.');
        (
            parts.next().and_then(|p| p.parse().ok()).unwrap_or(0),
            parts.next().and_then(|p| p.parse().ok()).unwrap_or(0),
        )
    }

    /// Whether the pinned engine version proves the chosen bridge.
    pub fn supports(&self, operation: &str) -> bool {
        match self.decision(operation) {
            Some(decision) => self.engine.parsed() >= self.minimum(decision),
            None => false,
        }
    }

    /// The capability gap for an operation, if the engine cannot run it.
    pub fn gap(&self, operation: &str) -> Option<String> {
        match self.decision(operation) {
            Some(_) if self.supports(operation) => None,
            Some(decision) => Some(format!(
                "{} needs bridge {} >= {} (engine is {})",
                decision.operation,
                decision.bridge.as_str(),
                decision.minimum_version,
                self.engine.version
            )),
            None => Some(format!("{operation} is not part of the Unreal contract")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_spike_records_a_bridge_and_reason_per_operation() {
        let spike = BridgeSpike::probe(EngineVersion::new("5.3.2", "b1"));
        for operation in UNREAL_OPERATIONS {
            let decision = spike.decision(operation).expect("decision recorded");
            assert!(!decision.reason.is_empty());
            assert!(!decision.runtime_limit.is_empty());
            assert!(spike.supports(operation), "{operation}");
        }
    }

    #[test]
    fn an_old_engine_reports_a_capability_gap() {
        let spike = BridgeSpike::probe(EngineVersion::new("4.25.4", "b1"));
        assert!(!spike.supports("unreal.inspect_world"));
        let gap = spike.gap("unreal.validate").expect("gap reported");
        assert!(gap.contains("5.0"));
    }
}
