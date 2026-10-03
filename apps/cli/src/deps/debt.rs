//! Validated schema for the temporary P01 architecture-debt allowlist.

use std::path::Path;

use serde::Deserialize;

use super::{Violation, ViolationKind};

#[derive(Debug, Clone, Default, Deserialize)]
pub struct DebtFile {
    #[serde(default)]
    pub version: Option<u32>,
    #[serde(default)]
    pub dependency_debt: Vec<DependencyDebt>,
    #[serde(default)]
    pub forbidden_import_debt: Vec<ForbiddenImportDebt>,
    #[serde(default)]
    pub file_size_debt: Vec<FileSizeDebt>,
    #[serde(default)]
    pub module_boundary_debt: Vec<ModuleBoundaryDebt>,
    #[serde(default)]
    pub public_surface_debt: Vec<PublicSurfaceDebt>,
    #[serde(default)]
    pub wiring_debt: Vec<WiringDebt>,
}

/// A workspace crate with no production caller.
///
/// Recorded so `tests/architecture/wiring.rs` can tell genuine unwired code
/// from code that is reachable: the allowlist records the exception, the gate
/// fails on anything new and on any entry that stopped being an exception.
#[derive(Debug, Clone, Deserialize)]
pub struct WiringDebt {
    pub crate_name: String,
    #[serde(default)]
    pub loc: usize,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub remove_by_phase: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DependencyDebt {
    pub package: String,
    pub dependency: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub remove_by_phase: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ForbiddenImportDebt {
    #[serde(rename = "crate")]
    pub crate_name: String,
    pub pattern: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub remove_by_phase: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct FileSizeDebt {
    pub path: String,
    pub baseline_loc: usize,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub remove_by_phase: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ModuleBoundaryDebt {
    pub path: String,
    #[serde(default)]
    pub rule: Option<String>,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub remove_by_phase: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PublicSurfaceDebt {
    pub path: String,
    #[serde(default)]
    pub pattern: Option<String>,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub remove_by_phase: Option<String>,
}

impl DebtFile {
    pub fn load(path: &Path) -> Result<DebtFile, String> {
        let raw = std::fs::read_to_string(path)
            .map_err(|error| format!("cannot read debt file {}: {error}", path.display()))?;
        let debt: DebtFile = toml::from_str(&raw)
            .map_err(|error| format!("invalid debt file {}: {error}", path.display()))?;
        debt.validate()
            .map_err(|error| format!("invalid debt file {}: {error}", path.display()))?;
        Ok(debt)
    }

    fn validate(&self) -> Result<(), String> {
        if self.version != Some(1) {
            return Err("version must be 1".to_string());
        }
        for (section, entries) in [
            (
                "dependency_debt",
                self.dependency_debt
                    .iter()
                    .map(|entry| (&entry.reason, &entry.remove_by_phase))
                    .collect::<Vec<_>>(),
            ),
            (
                "forbidden_import_debt",
                self.forbidden_import_debt
                    .iter()
                    .map(|entry| (&entry.reason, &entry.remove_by_phase))
                    .collect(),
            ),
            (
                "file_size_debt",
                self.file_size_debt
                    .iter()
                    .map(|entry| (&entry.reason, &entry.remove_by_phase))
                    .collect(),
            ),
            (
                "module_boundary_debt",
                self.module_boundary_debt
                    .iter()
                    .map(|entry| (&entry.reason, &entry.remove_by_phase))
                    .collect(),
            ),
            (
                "public_surface_debt",
                self.public_surface_debt
                    .iter()
                    .map(|entry| (&entry.reason, &entry.remove_by_phase))
                    .collect(),
            ),
            (
                "wiring_debt",
                self.wiring_debt
                    .iter()
                    .map(|entry| (&entry.reason, &entry.remove_by_phase))
                    .collect(),
            ),
        ] {
            for (index, (reason, phase)) in entries.into_iter().enumerate() {
                validate_metadata(section, index, reason, phase.as_deref())?;
            }
        }
        Ok(())
    }

    pub fn allows(&self, violation: &Violation) -> bool {
        match violation.kind {
            ViolationKind::ForbiddenEdge | ViolationKind::ForbiddenExternal => {
                self.dependency_debt.iter().any(|debt| {
                    debt.package == violation.package && debt.dependency == violation.dependency
                })
            }
            ViolationKind::Cycle | ViolationKind::MissingPolicy => false,
        }
    }
}

fn validate_metadata(
    section: &str,
    index: usize,
    reason: &str,
    phase: Option<&str>,
) -> Result<(), String> {
    if reason.trim().is_empty() {
        return Err(format!("{section}[{index}].reason must not be empty"));
    }
    let Some(phase) = phase else {
        return Err(format!("{section}[{index}].remove_by_phase is required"));
    };
    let valid_phase = phase
        .strip_prefix('P')
        .and_then(|digits| digits.parse::<u8>().ok())
        .is_some_and(|number| phase.len() == 3 && number <= 15);
    if !valid_phase {
        return Err(format!(
            "{section}[{index}].remove_by_phase must be P00 through P15"
        ));
    }
    Ok(())
}
