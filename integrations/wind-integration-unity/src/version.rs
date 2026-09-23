//! Engine version probe and the supported-operation matrix (WA07.P1.T1).
//!
//! The matrix is *probed* against the pinned engine version/build; an
//! operation that is not proven for that version is reported as a capability
//! gap. The bridge never falls back to guessing an API that was not probed.

use serde::{Deserialize, Serialize};

/// Every operation the Unity bridge can expose.
pub const UNITY_OPERATIONS: &[&str] = &[
    "unity.inspect_scene",
    "unity.list_assets",
    "unity.set_property",
    "unity.run_tests",
    "unity.build",
    "unity.screenshot",
];

/// The locked engine identity: version, build and C# scripting API level.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EngineVersion {
    pub version: String,
    pub build: String,
    pub scripting_api: String,
}

impl EngineVersion {
    pub fn new(
        version: impl Into<String>,
        build: impl Into<String>,
        scripting_api: impl Into<String>,
    ) -> Self {
        Self {
            version: version.into(),
            build: build.into(),
            scripting_api: scripting_api.into(),
        }
    }

    /// `(major, minor)` parsed from `2021.3.42f1`-style versions.
    pub fn parsed(&self) -> (u32, u32) {
        fn number(part: Option<&str>) -> u32 {
            part.map(|part| {
                part.chars()
                    .take_while(|character| character.is_ascii_digit())
                    .collect::<String>()
            })
            .and_then(|digits| digits.parse().ok())
            .unwrap_or(0)
        }
        let mut parts = self.version.split('.');
        (number(parts.next()), number(parts.next()))
    }

    pub fn at_least(&self, major: u32, minor: u32) -> bool {
        self.parsed() >= (major, minor)
    }
}

wind_kernel::string_enum!(
    /// Whether an operation is proven for the pinned engine.
    OperationState {
        Supported => "SUPPORTED",
        Unsupported => "UNSUPPORTED",
        CapabilityGap => "CAPABILITY_GAP",
    }
);

/// One probed operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperationSupport {
    pub operation: String,
    pub state: OperationState,
    #[serde(default)]
    pub minimum_version: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

impl OperationSupport {
    pub fn supported(operation: impl Into<String>, minimum_version: Option<&str>) -> Self {
        Self {
            operation: operation.into(),
            state: OperationState::Supported,
            minimum_version: minimum_version.map(str::to_string),
            reason: None,
        }
    }

    pub fn gap(
        operation: impl Into<String>,
        minimum_version: Option<&str>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            operation: operation.into(),
            state: OperationState::CapabilityGap,
            minimum_version: minimum_version.map(str::to_string),
            reason: Some(reason.into()),
        }
    }

    pub fn unsupported(operation: impl Into<String>) -> Self {
        Self {
            operation: operation.into(),
            state: OperationState::Unsupported,
            minimum_version: None,
            reason: Some("not part of the Unity bridge contract".to_string()),
        }
    }

    pub fn is_supported(&self) -> bool {
        self.state == OperationState::Supported
    }
}

/// The probed support matrix for one engine installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupportMatrix {
    engine: EngineVersion,
    entries: Vec<OperationSupport>,
}

impl SupportMatrix {
    /// Probe the contract against a concrete engine version. The rules mirror
    /// the documented API availability for the pinned version; anything not
    /// proven becomes a capability gap with a concrete reason.
    pub fn probe(engine: EngineVersion) -> Self {
        let mut entries = Vec::new();
        for operation in UNITY_OPERATIONS {
            let entry = match *operation {
                "unity.inspect_scene" | "unity.list_assets" | "unity.set_property" => {
                    OperationSupport::supported(*operation, Some("2019.4"))
                }
                "unity.screenshot" => OperationSupport::supported(*operation, Some("2019.4")),
                "unity.run_tests" => {
                    if engine.at_least(2021, 3) {
                        OperationSupport::supported(*operation, Some("2021.3"))
                    } else {
                        OperationSupport::gap(
                            *operation,
                            Some("2021.3"),
                            "batchmode executeMethod probe is unavailable before 2021.3",
                        )
                    }
                }
                "unity.build" => {
                    if engine.at_least(2020, 1) {
                        OperationSupport::supported(*operation, Some("2020.1"))
                    } else {
                        OperationSupport::gap(
                            *operation,
                            Some("2020.1"),
                            "BuildPipeline probe is unavailable before 2020.1",
                        )
                    }
                }
                other => OperationSupport::unsupported(other),
            };
            entries.push(entry);
        }
        Self { engine, entries }
    }

    pub fn engine(&self) -> &EngineVersion {
        &self.engine
    }

    pub fn entries(&self) -> &[OperationSupport] {
        &self.entries
    }

    pub fn get(&self, operation: &str) -> Option<&OperationSupport> {
        self.entries
            .iter()
            .find(|entry| entry.operation == operation)
    }

    pub fn supports(&self, operation: &str) -> bool {
        self.get(operation)
            .is_some_and(OperationSupport::is_supported)
    }

    /// The capability gap for an operation, if it cannot run here.
    pub fn gap(&self, operation: &str) -> Option<&OperationSupport> {
        self.get(operation).filter(|entry| !entry.is_supported())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_engines_expose_capability_gaps_instead_of_guessing() {
        let matrix = SupportMatrix::probe(EngineVersion::new("2019.4.40f1", "b40", "net4x"));
        assert!(matrix.supports("unity.inspect_scene"));
        assert!(!matrix.supports("unity.run_tests"));
        let gap = matrix.gap("unity.run_tests").expect("gap is reported");
        assert_eq!(gap.state, OperationState::CapabilityGap);
        assert!(gap.reason.as_deref().unwrap_or_default().contains("2021.3"));
    }

    #[test]
    fn pinned_versions_probe_supported_operations() {
        let matrix = SupportMatrix::probe(EngineVersion::new("2021.3.42f1", "b42", "netstandard"));
        for operation in UNITY_OPERATIONS {
            assert!(matrix.supports(operation), "{operation}");
        }
    }

    #[test]
    fn versions_parse_and_compare() {
        let engine = EngineVersion::new("2021.3.42f1", "b42", "netstandard");
        assert_eq!(engine.parsed(), (2021, 3));
        assert!(engine.at_least(2021, 3));
        assert!(!engine.at_least(2022, 1));
    }
}
