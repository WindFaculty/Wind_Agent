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
//! * `tests/architecture/*.rs` via `tests/architecture/crates/wind-architecture-tests`;
//! * `tests/architecture/metadata.violation.json` (DEP-002).

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;

mod debt;
pub use debt::{
    DebtFile, DependencyDebt, FileSizeDebt, ForbiddenImportDebt, ModuleBoundaryDebt,
    PublicSurfaceDebt, WiringDebt,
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
}

struct Policy {
    name: &'static str,
    allowed_internal: &'static [&'static str],
    /// Hostile infrastructure crates that must not appear in this crate's
    /// declared dependency set. Storage adapters may explicitly allow the one
    /// they own (e.g. `wind-adapters` owns rusqlite).
    allowed_external: &'static [&'static str],
}

/// Dependency direction from `docs/13-dependency-model.md`, G01 §3.1 and the
/// Core V2 target graph (P13 final crate set):
///
/// ```text
/// apps (wind-cli)
///   -> runtime (wind-runtime)
///   -> adapters (wind-adapters) -> core capabilities -> kernel
///   -> platform (wind-platform) -> kernel
/// ```
///
/// `wind-fixtures` is test-only; `wind-architecture-tests` is dev-only.
const POLICIES: &[Policy] = &[
    Policy {
        name: "wind-kernel",
        allowed_internal: &[],
        allowed_external: &[],
    },
    Policy {
        name: "wind-protocol",
        allowed_internal: &["wind-kernel"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-agent",
        allowed_internal: &["wind-kernel", "wind-model", "wind-tooling"],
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
        name: "wind-context",
        allowed_internal: &["wind-kernel", "wind-model"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-code-intelligence",
        // Code Intelligence owns repository facts and relations; parsing,
        // indexing and persistence live in adapters. WA07 adds the kernel
        // string-enum contract for the generic evidence vocabulary.
        allowed_internal: &["wind-kernel"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-decision",
        // Desktop V1 Local Decision Model contract: the engine-agnostic
        // `LocalModelRuntime` / `DecisionTraceStore` ports, the runtime
        // registry and the fallback-honest decision service. Leaf crate: no
        // internal or hostile infrastructure dependency, so `desktop/15`
        // engines and the SQL repository both implement its ports.
        allowed_internal: &[],
        allowed_external: &[],
    },
    Policy {
        name: "wind-memory",
        // WA08 memory: run-evidence bundles, lessons, scoped retrieval and
        // invalidation are domain records; persistence lives in adapters.
        allowed_internal: &["wind-kernel"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-skills",
        // WA08 skills: skill manifests, resolver, registry and generation.
        // Permissions are checked against the security grant vocabulary and
        // are never widened by a package.
        allowed_internal: &["wind-kernel", "wind-security"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-evolution",
        // WA09 evolution: candidate lifecycle, experiments, beta activation and
        // proposals. Domain only; OS isolation and promotion authority live in
        // wind-platform and wind-supervisor.
        allowed_internal: &["wind-kernel"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-evaluation",
        // WA09 independent evaluator: task splits, runner, grading and
        // regression. No candidate or release authority.
        allowed_internal: &["wind-kernel"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-session",
        allowed_internal: &[
            "wind-agent",
            "wind-fixtures",
            "wind-kernel",
            "wind-platform",
            "wind-protocol",
        ],
        allowed_external: &[],
    },
    Policy {
        name: "wind-security",
        allowed_internal: &[
            "wind-fixtures",
            "wind-kernel",
            "wind-platform",
            "wind-protocol",
            "wind-tooling",
        ],
        allowed_external: &[],
    },
    Policy {
        name: "wind-workspace",
        allowed_internal: &["wind-fixtures", "wind-kernel", "wind-platform"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-platform",
        // Platform owns OS/SQLite/logging/config mechanics; it never imports a
        // capability.
        allowed_internal: &["wind-kernel"],
        allowed_external: &["windows-sys", "rusqlite", "tracing-subscriber", "toml"],
    },
    Policy {
        name: "wind-adapters",
        // The only crate that implements capability ports over concrete
        // infrastructure (SQLite, HTTP providers, local filesystem, tools).
        allowed_internal: &[
            "wind-agent",
            "wind-code-intelligence",
            "wind-context",
            "wind-decision",
            "wind-fixtures",
            "wind-kernel",
            "wind-model",
            "wind-platform",
            "wind-protocol",
            "wind-security",
            "wind-session",
            "wind-tooling",
            "wind-workspace",
            "wind-integration-meshy",
            // desktop/12-film-davinci: the host-side Edit-stage adapter drives
            // the measured Resolve lanes (discovery/edition gate, in-app
            // bridge, EDL/OTIO handoff) behind the `EditBackend` seam.
            "wind-integration-resolve",
            // P03: the durable integration gate store implements the
            // `wind-integration-host` GateStore port (SQL stays in adapters).
            "wind-integration-host",
            "wind-integration-sdk",
        ],
        allowed_external: &["rusqlite", "reqwest", "tokio"],
    },
    Policy {
        name: "wind-runtime",
        // Composition root: the only place allowed to know the whole graph.
        allowed_internal: &[
            "wind-adapters",
            "wind-agent",
            "wind-code-intelligence",
            "wind-context",
            "wind-decision",
            "wind-evaluation",
            "wind-evolution",
            "wind-fixtures",
            "wind-kernel",
            "wind-memory",
            "wind-model",
            "wind-platform",
            "wind-protocol",
            "wind-router",
            "wind-security",
            "wind-session",
            "wind-skills",
            "wind-supervisor",
            "wind-tooling",
            "wind-workspace",
            "wind-integration-sdk",
            "wind-integration-host",
            "wind-integration-browser",
            "wind-integration-desktop",
            "wind-integration-vscode",
            "wind-integration-mcp",
            "wind-capture",
            "wind-integration-unity",
            "wind-integration-unreal",
            "wind-integration-research",
            "wind-integration-meshy",
            "wind-integration-blender",
        ],
        allowed_external: &["rusqlite"],
    },
    Policy {
        name: "wind-router",
        // Standalone ADR-017 service: owns the provider adapters it dispatches,
        // its own SQLite request store, and the loopback REST/SSE transport (the
        // only other owner of reqwest/tokio/axum besides wind-adapters).
        allowed_internal: &[
            "wind-adapters",
            "wind-agent",
            "wind-fixtures",
            "wind-kernel",
            "wind-model",
            "wind-security",
        ],
        allowed_external: &["axum", "reqwest", "tokio", "rusqlite"],
    },
    Policy {
        name: "wind-fixtures",
        // Deterministic test doubles; never linked into production builds.
        allowed_internal: &["wind-kernel", "wind-model", "wind-tooling"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-cli",
        // The CLI enters through the runtime facades only.
        allowed_internal: &["wind-runtime"],
        allowed_external: &["clap"],
    },
    Policy {
        name: "wind-host",
        // The standalone host owns the runtime and serves the control pipe. The
        // extra internal crates are test-only dev-dependencies used by the
        // system acceptance suites (`wp03`, `wp04`, `p01`, `p02`); they never
        // enter the host production graph, but `cargo metadata` lists dev-deps
        // alongside normal ones, so the policy must name them here.
        allowed_internal: &[
            "wind-agent",
            "wind-fixtures",
            "wind-integration-host",
            "wind-integration-sdk",
            "wind-kernel",
            "wind-platform",
            "wind-protocol",
            "wind-runtime",
            "wind-security",
        ],
        allowed_external: &[],
    },
    Policy {
        name: "wind-supervisor",
        // Process lifecycle plus WA09 release/promotion/rollback authority. It
        // consumes the evolution domain types but owns the selection itself.
        allowed_internal: &["wind-evolution", "wind-kernel"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-desktop",
        // Desktop control-plane shell over the shared control client.
        allowed_internal: &["wind-runtime"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-desktop-app",
        // Tauri application shell over the shared desktop, runtime and
        // platform APIs. Tauri is allowed only at this executable boundary.
        allowed_internal: &["wind-desktop", "wind-platform", "wind-runtime"],
        allowed_external: &["tauri"],
    },
    Policy {
        name: "wind-architecture-tests",
        allowed_internal: &["wind-cli"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-integration-sdk",
        // Contract kit only: no I/O, no policy, no orchestrator coupling.
        allowed_internal: &["wind-kernel"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-integration-host",
        // The single gate composes the grant and resource-lease owners. P03
        // adds the platform process/job mechanics for plugin containment.
        allowed_internal: &[
            "wind-integration-sdk",
            "wind-kernel",
            "wind-platform",
            "wind-security",
            "wind-workspace",
        ],
        allowed_external: &[],
    },
    Policy {
        name: "wind-integration-browser",
        allowed_internal: &["wind-integration-sdk", "wind-kernel"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-integration-desktop",
        allowed_internal: &["wind-integration-sdk", "wind-kernel"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-integration-vscode",
        // WP05 VS Code bridge: extension command allowlist and buffer-revision
        // conflict guard; the editor transport is a port.
        allowed_internal: &["wind-integration-sdk", "wind-kernel"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-integration-mcp",
        allowed_internal: &["wind-integration-sdk", "wind-kernel"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-capture",
        // WA06 capture worker: owns the recording session/segment state machine
        // and composes the grant contract; media I/O stays behind its ports.
        allowed_internal: &["wind-integration-sdk", "wind-kernel", "wind-security"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-integration-unity",
        // WA07 Unity connector + WP13 native slice. WP13 ingests the WP10
        // `BlenderAssetManifest` and the WP09 Meshy `AssetManifest`, so the two
        // upstream integration domains are explicit, acyclic dependencies; the
        // C# bridge remains a port.
        allowed_internal: &[
            "wind-integration-blender",
            "wind-integration-meshy",
            "wind-integration-sdk",
            "wind-kernel",
            "wind-security",
        ],
        allowed_external: &[],
    },
    Policy {
        name: "wind-integration-unreal",
        // WA07 Unreal connector + WP11 cinematic/FILM pipeline. WP11 ingests the
        // WP10 `BlenderAssetManifest` and the WP09 Meshy `AssetManifest`, so the
        // two upstream integration domains are explicit, acyclic dependencies.
        allowed_internal: &[
            "wind-integration-blender",
            "wind-integration-meshy",
            "wind-integration-sdk",
            "wind-kernel",
            "wind-security",
        ],
        allowed_external: &[],
    },
    Policy {
        name: "wind-integration-research",
        // WA07 research: provenance, normalization, calculations and report
        // verification; no I/O beyond the SDK contract.
        allowed_internal: &["wind-integration-sdk", "wind-kernel", "wind-security"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-integration-meshy",
        // WP09 Meshy asset domain: task lifecycle, AC19 reconcile, manifest,
        // download/URL refresh, cache and an isolated credit budget. The live
        // reqwest transport is implemented by wind-adapters behind the ports.
        allowed_internal: &["wind-integration-sdk", "wind-kernel", "wind-security"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-integration-blender",
        // WP10 Blender native domain: version-locked discovery, headless bpy
        // scripting, AC20 scene/effect validation, .blend operation locking and
        // the interchange manifest. Process mechanics use std::process; no HTTP
        // client, no tokio, no SQLite.
        allowed_internal: &["wind-integration-sdk"],
        allowed_external: &[],
    },
    Policy {
        name: "wind-integration-resolve",
        // desktop/12-film-davinci: DaVinci Resolve's measured three lanes —
        // external scripting (edition-gated), the in-app Fusion script bridge
        // and the ungated EDL/OTIO handoff. Domain + process mechanics only:
        // std::process for fuscript, std::net for the bridge loopback socket,
        // std::fs for interchange documents. No HTTP client, no SQLite.
        allowed_internal: &["wind-integration-sdk", "wind-kernel"],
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
