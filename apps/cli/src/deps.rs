//! Dependency enforcement (G01-09): forbidden edges, forbidden external
//! crates and cycles, evaluated from `cargo metadata` JSON.
//!
//! P01 adds the architecture debt allowlist (`architecture-debt.toml`):
//! existing violations listed there pass temporarily, any other violation
//! fails. Cycles and missing policies can never be allowlisted.
//!
//! The same checker is exercised by:
//! * `scripts/check-deps.ps1` and CI job `ci-dependency`;
//! * `apps/cli/tests/dependency_rules.rs` (real workspace + violation fixture);
//! * `tests/architecture/*.rs` via `crates/wind-architecture-tests`;
//! * `tests/architecture/metadata.violation.json` (DEP-002).

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;

mod debt;
pub use debt::{
    DebtFile, DependencyDebt, FileSizeDebt, ForbiddenImportDebt, ModuleBoundaryDebt,
    PublicSurfaceDebt,
};

pub struct DepsArgs {
    pub json: bool,
    pub metadata: Option<PathBuf>,
    pub manifest_dir: Option<PathBuf>,
    /// Optional `architecture-debt.toml` allowlist. When present, allowlisted
    /// dependency violations are reported as debt instead of failing.
    pub debt: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Violation {
    pub kind: ViolationKind,
    pub package: String,
    pub dependency: String,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ViolationKind {
    ForbiddenEdge,
    ForbiddenExternal,
    Cycle,
    MissingPolicy,
}

#[derive(Debug, Clone, Default)]
pub struct Report {
    pub packages_checked: usize,
    pub violations: Vec<Violation>,
}

impl Report {
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "status": if self.violations.is_empty() { "ok" } else { "violation" },
            "packages_checked": self.packages_checked,
            "violations": self.violations,
        })
    }

    /// Split raw violations into allowlisted debt and remaining violations.
    /// Cycles and missing policies are never allowlisted.
    pub fn partition(self, debt: &DebtFile) -> (Report, Vec<Violation>) {
        let mut remaining = Vec::new();
        let mut allowed = Vec::new();
        for violation in self.violations {
            if debt.allows(&violation) {
                allowed.push(violation);
            } else {
                remaining.push(violation);
            }
        }
        (
            Report {
                packages_checked: self.packages_checked,
                violations: remaining,
            },
            allowed,
        )
    }
}

/// Result of `check`: raw violations split by the debt allowlist.
#[derive(Debug, Default)]
pub struct CheckReport {
    pub packages_checked: usize,
    pub violations: Vec<Violation>,
    pub allowed: Vec<Violation>,
    pub stale_debt: Vec<String>,
}

impl CheckReport {
    pub fn ok(&self) -> bool {
        self.violations.is_empty()
    }

    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "status": if self.ok() { "ok" } else { "violation" },
            "packages_checked": self.packages_checked,
            "violations": self.violations,
            "allowed_debt": self.allowed,
            "stale_debt": self.stale_debt,
        })
    }
}

/// Debt entries that no longer match any raw violation; they must be deleted.
pub fn stale_dependency_debt<'a>(
    debt: &'a DebtFile,
    violations: &[Violation],
) -> Vec<&'a DependencyDebt> {
    debt.dependency_debt
        .iter()
        .filter(|entry| {
            !violations.iter().any(|violation| {
                violation.package == entry.package && violation.dependency == entry.dependency
            })
        })
        .collect()
}

#[derive(Debug, Deserialize)]
struct Metadata {
    packages: Vec<Package>,
}

#[derive(Debug, Deserialize)]
struct Package {
    name: String,
    #[serde(default)]
    dependencies: Vec<Dependency>,
}

#[derive(Debug, Deserialize)]
struct Dependency {
    name: String,
    #[serde(default)]
    kind: Option<String>,
}

struct Policy {
    name: &'static str,
    allowed_internal: &'static [&'static str],
    /// Hostile infrastructure crates that must not appear in this crate's
    /// declared dependency set. Storage adapters may explicitly allow the one
    /// they own (e.g. `wind-storage` owns rusqlite).
    allowed_external: &'static [&'static str],
}

/// Dependency direction from `docs/13-dependency-model.md`, G01 §3.1 and
/// G02 §2 (durable runtime composition).
const POLICIES: &[Policy] = &[
    Policy {
        name: "wind-kernel",
        allowed_internal: &[],
        allowed_external: &[],
    },
    Policy {
        name: "wind-domain",
        allowed_internal: &["wind-kernel", "wind-tooling"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-protocol",
        allowed_internal: &["wind-kernel", "wind-domain"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-fixtures",
        allowed_internal: &["wind-kernel", "wind-domain", "wind-model", "wind-tooling"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-contracts",
        allowed_internal: &[
            "wind-kernel",
            "wind-protocol",
            "wind-model",
            "wind-tooling",
            "wind-security",
            "wind-agent",
        ],
        allowed_external: &[],
    },
    Policy {
        name: "wind-model",
        allowed_internal: &["wind-kernel"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-tooling",
        allowed_internal: &["wind-kernel"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-security",
        allowed_internal: &[
            "wind-domain",
            "wind-fixtures",
            "wind-kernel",
            "wind-protocol",
            "wind-tooling",
            "wind-storage",
        ],
        allowed_external: &[],
    },
    Policy {
        name: "wind-platform",
        allowed_internal: &["wind-kernel"],
        allowed_external: &["windows-sys", "rusqlite"],
    },
    Policy {
        name: "wind-adapters",
        allowed_internal: &["wind-domain", "wind-platform"],
        allowed_external: &["rusqlite"],
    },
    Policy {
        name: "wind-config",
        allowed_internal: &["wind-domain"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-observability",
        allowed_internal: &["wind-domain"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-storage",
        allowed_internal: &["wind-adapters", "wind-platform", "wind-domain"],
        allowed_external: &["rusqlite"],
    },
    Policy {
        name: "wind-workspace",
        allowed_internal: &[
            "wind-domain",
            "wind-fixtures",
            "wind-kernel",
            "wind-storage",
        ],
        allowed_external: &[],
    },
    Policy {
        name: "wind-event-runtime",
        allowed_internal: &[
            "wind-domain",
            "wind-fixtures",
            "wind-kernel",
            "wind-protocol",
            "wind-storage",
            "wind-platform",
        ],
        allowed_external: &[],
    },
    Policy {
        name: "wind-command-runtime",
        allowed_internal: &[
            "wind-domain",
            "wind-fixtures",
            "wind-kernel",
            "wind-protocol",
            "wind-storage",
            "wind-event-runtime",
        ],
        allowed_external: &[],
    },
    Policy {
        name: "wind-session",
        allowed_internal: &[
            "wind-domain",
            "wind-fixtures",
            "wind-kernel",
            "wind-protocol",
            "wind-storage",
            "wind-event-runtime",
        ],
        allowed_external: &[],
    },
    Policy {
        name: "wind-session-runtime",
        allowed_internal: &["wind-session"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-artifacts",
        allowed_internal: &[
            "wind-domain",
            "wind-fixtures",
            "wind-kernel",
            "wind-storage",
            "wind-event-runtime",
            "wind-platform",
        ],
        allowed_external: &[],
    },
    Policy {
        name: "wind-secrets",
        allowed_internal: &["wind-domain", "wind-observability", "wind-platform"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-model-catalog",
        allowed_internal: &["wind-model"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-providers",
        allowed_internal: &["wind-model", "wind-observability"],
        allowed_external: &["reqwest", "tokio"],
    },
    Policy {
        name: "wind-context",
        allowed_internal: &["wind-model"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-context-core",
        allowed_internal: &["wind-context"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-instruction-runtime",
        allowed_internal: &["wind-context"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-model-gateway",
        allowed_internal: &[
            "wind-model",
            "wind-fixtures",
            "wind-domain",
            "wind-kernel",
            "wind-providers",
        ],
        allowed_external: &[],
    },
    Policy {
        name: "wind-agent",
        allowed_internal: &["wind-domain", "wind-kernel", "wind-model", "wind-tooling"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-agent-runtime",
        allowed_internal: &[
            "wind-agent",
            "wind-contracts",
            "wind-domain",
            "wind-fixtures",
            "wind-kernel",
            "wind-storage",
            "wind-event-runtime",
            "wind-context",
            "wind-model",
            "wind-tooling",
        ],
        allowed_external: &[],
    },
    Policy {
        name: "wind-policy",
        allowed_internal: &["wind-security"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-approval",
        allowed_internal: &["wind-security"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-sandbox",
        allowed_internal: &["wind-security"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-tool-runtime",
        allowed_internal: &[
            "wind-domain",
            "wind-fixtures",
            "wind-kernel",
            "wind-model",
            "wind-protocol",
            "wind-tooling",
            "wind-platform",
            "wind-storage",
            "wind-workspace",
            "wind-event-runtime",
            "wind-security",
        ],
        allowed_external: &[],
    },
    Policy {
        name: "wind-runtime",
        // P12 composition root: the only crate allowed to know the whole graph.
        // It composes capability cores, adapters, platform services and the
        // persistence bridge; no infrastructure crate is allowed directly.
        allowed_internal: &[
            "wind-domain",
            "wind-kernel",
            "wind-protocol",
            "wind-fixtures",
            "wind-config",
            "wind-observability",
            "wind-storage",
            "wind-workspace",
            "wind-event-runtime",
            "wind-command-runtime",
            "wind-session",
            "wind-artifacts",
            "wind-secrets",
            "wind-model",
            "wind-providers",
            "wind-context",
            "wind-agent-runtime",
            "wind-tool-runtime",
            "wind-tooling",
            "wind-security",
            "wind-platform",
        ],
        allowed_external: &[],
    },
    Policy {
        name: "wind-app",
        // P12: compatibility bridge only; it re-exports the runtime surface.
        allowed_internal: &["wind-runtime"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-cli",
        // P12: the CLI enters through the runtime facades only.
        allowed_internal: &["wind-runtime"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-architecture-tests",
        allowed_internal: &["wind-cli"],
        allowed_external: &[],
    },
];

/// With `cargo metadata --no-deps`, every package is a workspace member.
/// `wind-*` is the repository-wide naming contract; a member without a policy
/// is reported as `MissingPolicy` and can never be allowlisted as debt.
fn is_workspace_crate(name: &str) -> bool {
    name.starts_with("wind-")
}

/// External crates that must never appear in the foundation graph unless the
/// owning adapter explicitly allows them.
const FORBIDDEN_EXTERNAL: &[&str] = &[
    "rusqlite", "sqlx", "reqwest", "tokio", "hyper", "axum", "tauri", "ureq",
];

/// `wind-domain` additionally restricts its whole dependency set.
const DOMAIN_ALLOWED_EXTERNAL: &[&str] = &["serde", "serde_json", "thiserror", "time"];

/// Evaluate a `cargo metadata` JSON document.
pub fn check_metadata_json(raw: &str) -> Result<Report, String> {
    let metadata: Metadata =
        serde_json::from_str(raw).map_err(|error| format!("invalid metadata JSON: {error}"))?;
    Ok(check_packages(&metadata.packages))
}

fn check_packages(packages: &[Package]) -> Report {
    let mut report = Report::default();
    let mut present = Vec::new();

    for package in packages {
        if !is_workspace_crate(&package.name) {
            continue;
        }
        present.push(package.name.clone());
        report.packages_checked += 1;

        let Some(policy) = POLICIES.iter().find(|policy| policy.name == package.name) else {
            report.violations.push(Violation {
                kind: ViolationKind::MissingPolicy,
                package: package.name.clone(),
                dependency: String::new(),
                message: format!(
                    "{} has no dependency policy; add it before merging",
                    package.name
                ),
            });
            continue;
        };

        for dependency in &package.dependencies {
            let is_dev = dependency.kind.as_deref() == Some("dev");
            let looks_internal = dependency.name.starts_with("wind-");

            if looks_internal && !policy.allowed_internal.contains(&dependency.name.as_str()) {
                report.violations.push(Violation {
                    kind: ViolationKind::ForbiddenEdge,
                    package: package.name.clone(),
                    dependency: dependency.name.clone(),
                    message: format!(
                        "{} -> {} (forbidden internal edge; allowed: {:?})",
                        package.name, dependency.name, policy.allowed_internal
                    ),
                });
                continue;
            }

            if FORBIDDEN_EXTERNAL.contains(&dependency.name.as_str())
                && !policy.allowed_external.contains(&dependency.name.as_str())
            {
                report.violations.push(Violation {
                    kind: ViolationKind::ForbiddenExternal,
                    package: package.name.clone(),
                    dependency: dependency.name.clone(),
                    message: format!(
                        "{} -> {} (forbidden external crate in foundation graph)",
                        package.name, dependency.name
                    ),
                });
                continue;
            }

            if package.name == "wind-domain"
                && !is_dev
                && !DOMAIN_ALLOWED_EXTERNAL.contains(&dependency.name.as_str())
                && !is_workspace_crate(&dependency.name)
            {
                report.violations.push(Violation {
                    kind: ViolationKind::ForbiddenExternal,
                    package: package.name.clone(),
                    dependency: dependency.name.clone(),
                    message: format!(
                        "wind-domain -> {} (domain must stay infrastructure-free; allowed: {:?})",
                        dependency.name, DOMAIN_ALLOWED_EXTERNAL
                    ),
                });
            }
        }
    }

    report.violations.extend(detect_cycles(packages));
    report
}

fn detect_cycles(packages: &[Package]) -> Vec<Violation> {
    let mut violations = Vec::new();
    let nodes: Vec<&str> = packages
        .iter()
        .map(|package| package.name.as_str())
        .filter(|name| is_workspace_crate(name))
        .collect();

    fn visit(
        node: &str,
        packages: &[Package],
        stack: &mut Vec<String>,
        visited: &mut Vec<String>,
        violations: &mut Vec<Violation>,
    ) {
        if let Some(position) = stack.iter().position(|entry| entry == node) {
            let mut cycle = stack[position..].to_vec();
            cycle.push(node.to_string());
            violations.push(Violation {
                kind: ViolationKind::Cycle,
                package: node.to_string(),
                dependency: cycle.join(" -> "),
                message: format!("dependency cycle detected: {}", cycle.join(" -> ")),
            });
            return;
        }
        if visited.iter().any(|entry| entry == node) {
            return;
        }
        stack.push(node.to_string());
        if let Some(package) = packages.iter().find(|p| p.name == node) {
            for dependency in &package.dependencies {
                if is_workspace_crate(&dependency.name) {
                    visit(&dependency.name, packages, stack, visited, violations);
                }
            }
        }
        stack.pop();
        visited.push(node.to_string());
    }

    let mut visited = Vec::new();
    for node in nodes {
        let mut stack = Vec::new();
        visit(node, packages, &mut stack, &mut visited, &mut violations);
    }
    violations
}

/// Run the checker against the workspace (or a fixture metadata file).
pub fn check_from_options(args: &DepsArgs) -> Result<Report, String> {
    let raw = match &args.metadata {
        Some(path) => std::fs::read_to_string(path)
            .map_err(|error| format!("cannot read metadata file {}: {error}", path.display()))?,
        None => {
            let directory = args
                .manifest_dir
                .clone()
                .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
            run_cargo_metadata(&directory)?
        }
    };
    check_metadata_json(&raw)
}

/// Run the checker and split the result with the optional `architecture-debt.toml`
/// allowlist (`DepsArgs::debt`). Without a debt file the report passes only when
/// there are no violations at all.
pub fn check(args: &DepsArgs) -> Result<CheckReport, String> {
    let report = check_from_options(args)?;
    let debt = match &args.debt {
        Some(path) => DebtFile::load(path)?,
        None => DebtFile::default(),
    };
    // Staleness only makes sense against the real workspace: a metadata fixture
    // intentionally contains a subset of packages.
    let stale_debt = if args.metadata.is_some() {
        Vec::new()
    } else {
        stale_dependency_debt(&debt, &report.violations)
            .into_iter()
            .map(|entry| format!("{} -> {}", entry.package, entry.dependency))
            .collect()
    };
    let (remaining, allowed) = report.partition(&debt);
    Ok(CheckReport {
        packages_checked: remaining.packages_checked,
        violations: remaining.violations,
        allowed,
        stale_debt,
    })
}

fn run_cargo_metadata(directory: &Path) -> Result<String, String> {
    let output = Command::new("cargo")
        .args(["metadata", "--format-version", "1", "--no-deps"])
        .current_dir(directory)
        .output()
        .map_err(|error| format!("cannot run cargo metadata: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    String::from_utf8(output.stdout)
        .map_err(|error| format!("cargo metadata is not UTF-8: {error}"))
}
