//! `wind doctor` application logic (G01-07 §18.2). Read-only: never creates or
//! migrates storage, never mutates configuration.

use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use wind_adapters::secrets::SecretStore as _;
use wind_platform::configuration::{load, LoadOptions};

use super::doctor_gates::{
    check_model_route, check_network, check_provider_timeouts, check_why_denied,
    effective_network_policy,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckStatus {
    Pass,
    Fail,
    Skip,
}

impl CheckStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            CheckStatus::Pass => "pass",
            CheckStatus::Fail => "fail",
            CheckStatus::Skip => "skip",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub status: CheckStatus,
    pub detail: String,
}

#[derive(Debug, Clone)]
pub struct DoctorOptions {
    pub workspace_root: PathBuf,
    pub profile: Option<String>,
    pub app_version: String,
    pub protocol_version: u32,
    pub logging_initialized: bool,
    pub env: Option<BTreeMap<String, String>>,
    /// `wind doctor --why-denied <DOMAIN|URL>`: answer "why is this route
    /// blocked" for one provider endpoint without a dispatch attempt.
    pub why_denied: Option<String>,
}

impl DoctorOptions {
    pub fn new(workspace_root: impl Into<PathBuf>, app_version: impl Into<String>) -> Self {
        Self {
            workspace_root: workspace_root.into(),
            profile: None,
            app_version: app_version.into(),
            protocol_version: wind_protocol::PROTOCOL_VERSION,
            logging_initialized: false,
            env: None,
            why_denied: None,
        }
    }

    fn load_options(&self) -> LoadOptions {
        match &self.env {
            Some(env) => LoadOptions {
                workspace_root: self.workspace_root.clone(),
                profile_override: self.profile.clone(),
                cli_wind: Default::default(),
                cli_logging: Default::default(),
                env: env.clone(),
            },
            None => {
                let mut options = LoadOptions::from_process(&self.workspace_root);
                options.profile_override = self.profile.clone();
                options
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct DoctorReport {
    pub checks: BTreeMap<String, Check>,
}

impl DoctorReport {
    pub fn status(&self) -> CheckStatus {
        if self
            .checks
            .values()
            .any(|check| check.status == CheckStatus::Fail)
        {
            CheckStatus::Fail
        } else {
            CheckStatus::Pass
        }
    }

    pub fn is_ok(&self) -> bool {
        self.status() == CheckStatus::Pass
    }

    /// Machine-readable output (`wind doctor --json`, CLI-005). Never contains
    /// secret material: only statuses, versions and sanitized paths.
    pub fn to_json(&self) -> serde_json::Value {
        let mut checks = serde_json::Map::new();
        let mut details = serde_json::Map::new();
        for (name, check) in &self.checks {
            checks.insert(name.clone(), json!(check.status.as_str()));
            if !check.detail.is_empty() {
                details.insert(name.clone(), json!(check.detail));
            }
        }
        json!({
            "status": if self.status() == CheckStatus::Pass { "ok" } else { "error" },
            "checks": checks,
            "details": details,
            "version": {
                "wind": self.checks.get("version").map(|c| c.detail.clone()).unwrap_or_default(),
            }
        })
    }
}

/// Run every doctor check without mutating the environment.
pub fn run_doctor(options: &DoctorOptions) -> DoctorReport {
    let mut checks = BTreeMap::new();

    checks.insert(
        "version".to_string(),
        Check {
            status: CheckStatus::Pass,
            detail: format!(
                "wind {} (protocol {}, schema {})",
                options.app_version,
                options.protocol_version,
                wind_protocol::SCHEMA_VERSION
            ),
        },
    );

    checks.insert(
        "os".to_string(),
        Check {
            status: if cfg!(windows) {
                CheckStatus::Pass
            } else {
                CheckStatus::Skip
            },
            detail: format!(
                "{} {} ({})",
                std::env::consts::OS,
                std::env::consts::ARCH,
                if cfg!(windows) {
                    "windows reference platform"
                } else {
                    "non-reference platform"
                }
            ),
        },
    );

    let workspace_ok = options.workspace_root.is_dir();
    checks.insert(
        "workspace".to_string(),
        Check {
            status: if workspace_ok {
                CheckStatus::Pass
            } else {
                CheckStatus::Fail
            },
            detail: format!("workspace root: {}", options.workspace_root.display()),
        },
    );

    let effective = match load(&options.load_options()) {
        Ok(config) => {
            checks.insert(
                "config".to_string(),
                Check {
                    status: CheckStatus::Pass,
                    detail: format!(
                        "{} file(s) loaded; profile={}",
                        config.loaded_files.len(),
                        config.profile
                    ),
                },
            );
            checks.insert(
                "config_path".to_string(),
                Check {
                    status: CheckStatus::Pass,
                    detail: if config.loaded_files.is_empty() {
                        "no config files; defaults in effect".to_string()
                    } else {
                        config
                            .loaded_files
                            .iter()
                            .map(|p| p.display().to_string())
                            .collect::<Vec<_>>()
                            .join("; ")
                    },
                },
            );
            Some(config)
        }
        Err(error) => {
            checks.insert(
                "config".to_string(),
                Check {
                    status: CheckStatus::Fail,
                    detail: error.to_string(),
                },
            );
            checks.insert(
                "config_path".to_string(),
                Check {
                    status: CheckStatus::Fail,
                    detail: error
                        .file
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "<defaults>".to_string()),
                },
            );
            None
        }
    };

    // B1/B2: the provider allowlist is configuration, resolved the same way the
    // broker resolves it, so the doctor can never report a gate the runtime does
    // not enforce.
    let network_policy = match effective_network_policy(&options.workspace_root) {
        Ok(policy) => Some(policy),
        Err(reason) => {
            checks.insert(
                "network".to_string(),
                Check {
                    status: CheckStatus::Skip,
                    detail: format!("provider allowlist not reported: {reason}"),
                },
            );
            None
        }
    };

    // G03: provider/model configuration and credential reference readiness.
    // Read-only: references are resolved but never printed.
    {
        let profile = effective
            .as_ref()
            .map(|config| config.profile.clone())
            .unwrap_or_else(|| wind_platform::configuration::DEFAULT_PROFILE.to_string());
        let env = options
            .env
            .clone()
            .unwrap_or_else(|| std::env::vars().collect());
        let provider_options = wind_platform::configuration::ProviderLoadOptions {
            workspace_root: options.workspace_root.clone(),
            profile,
            env: env.clone(),
        };
        match wind_platform::configuration::load_providers(&provider_options) {
            Ok(providers) => {
                if providers.instances.is_empty() {
                    checks.insert(
                        "providers".to_string(),
                        Check {
                            status: CheckStatus::Fail,
                            detail: "no provider instances configured; run wind setup".to_string(),
                        },
                    );
                } else {
                    let default = providers.resolved_default_instance();
                    checks.insert(
                        "providers".to_string(),
                        Check {
                            status: CheckStatus::Pass,
                            detail: format!(
                                "{} instance(s); default={}; model={}",
                                providers.instances.len(),
                                default
                                    .map(|instance| instance.id.as_str())
                                    .unwrap_or("<none>"),
                                default
                                    .map(|instance| instance.model.as_str())
                                    .unwrap_or("<none>")
                            ),
                        },
                    );
                    if let Some(policy) = network_policy.as_ref() {
                        checks.insert(
                            "network".to_string(),
                            check_network(policy, &providers.instances),
                        );
                    }
                    checks.insert(
                        "model_route".to_string(),
                        check_model_route(&providers, &env),
                    );
                    checks.insert(
                        "provider_timeouts".to_string(),
                        check_provider_timeouts(&providers),
                    );
                    match default.and_then(|instance| instance.credential_ref.as_deref()) {
                        None => {
                            checks.insert(
                                "provider_credential".to_string(),
                                Check {
                                    status: CheckStatus::Pass,
                                    detail: "default instance does not require a credential"
                                        .to_string(),
                                },
                            );
                        }
                        Some(reference) => {
                            let store = wind_adapters::secrets::LayeredSecretStore::new(
                                wind_adapters::secrets::OsCredentialStore::new(
                                    env.get("WIND_CREDENTIAL_NAMESPACE")
                                        .map(String::as_str)
                                        .unwrap_or("WindAgent"),
                                ),
                                wind_adapters::secrets::EnvSecretStore::from_map(env),
                            );
                            let status = match wind_adapters::secrets::SecretRef::parse(reference) {
                                Ok(parsed) => match store.resolve(&parsed) {
                                    Ok(_) => Check {
                                        status: CheckStatus::Pass,
                                        detail: format!("credential resolved from {reference}"),
                                    },
                                    Err(_) => Check {
                                        status: CheckStatus::Fail,
                                        detail: format!(
                                            "credential reference {reference} did not resolve"
                                        ),
                                    },
                                },
                                Err(error) => Check {
                                    status: CheckStatus::Fail,
                                    detail: format!("invalid credential reference: {error}"),
                                },
                            };
                            checks.insert("provider_credential".to_string(), status);
                        }
                    }
                }
            }
            Err(error) => {
                checks.insert(
                    "providers".to_string(),
                    Check {
                        status: CheckStatus::Fail,
                        detail: error.to_string(),
                    },
                );
                for name in ["model_route", "provider_timeouts"] {
                    checks.insert(
                        name.to_string(),
                        Check {
                            status: CheckStatus::Skip,
                            detail: "skipped because provider configuration is invalid".to_string(),
                        },
                    );
                }
            }
        }
    }

    // B1/Phase B gate: one command that answers "why is this route blocked",
    // with no dispatch and no trial burned to find out.
    if let Some(target) = options.why_denied.as_deref() {
        checks.insert(
            "why_denied".to_string(),
            match network_policy.as_ref() {
                Some(policy) => check_why_denied(target, policy),
                None => Check {
                    status: CheckStatus::Skip,
                    detail: "skipped because the provider allowlist could not be resolved"
                        .to_string(),
                },
            },
        );
    }

    match &effective {
        Some(config) => {
            let probe = probe_writable(&config.runtime_root);
            checks.insert(
                "runtime_root".to_string(),
                match probe {
                    Ok(()) => Check {
                        status: CheckStatus::Pass,
                        detail: format!("writable: {}", config.runtime_root.display()),
                    },
                    Err(reason) => Check {
                        status: CheckStatus::Fail,
                        detail: format!("{}: {reason}", config.runtime_root.display()),
                    },
                },
            );
            checks.insert(
                "storage".to_string(),
                check_storage(&config.runtime_root, config.storage.busy_timeout_ms),
            );
            checks.insert(
                "disk_space".to_string(),
                check_disk_space(&config.runtime_root, config.storage.min_free_bytes),
            );
        }
        None => {
            checks.insert(
                "runtime_root".to_string(),
                Check {
                    status: CheckStatus::Skip,
                    detail: "skipped because configuration is invalid".to_string(),
                },
            );
            checks.insert(
                "storage".to_string(),
                Check {
                    status: CheckStatus::Skip,
                    detail: "skipped because configuration is invalid".to_string(),
                },
            );
            checks.insert(
                "disk_space".to_string(),
                Check {
                    status: CheckStatus::Skip,
                    detail: "skipped because configuration is invalid".to_string(),
                },
            );
        }
    }

    checks.insert("schema".to_string(), check_schema(&options.workspace_root));

    checks.insert(
        "code_intelligence".to_string(),
        check_code_intelligence(&options.workspace_root),
    );

    checks.insert(
        "logging".to_string(),
        Check {
            status: if options.logging_initialized {
                CheckStatus::Pass
            } else {
                CheckStatus::Skip
            },
            detail: if options.logging_initialized {
                "logging initialized with redaction enabled".to_string()
            } else {
                "logging not initialized in this process".to_string()
            },
        },
    );

    checks.insert(
        "python_fixture".to_string(),
        probe_command("python", &["--version"], "optional at G01 (UC-12)"),
    );
    checks.insert(
        "git".to_string(),
        probe_command("git", &["--version"], "optional at G01"),
    );

    DoctorReport { checks }
}

/// WA01 B07: free space below `storage.min_free_bytes` is a finite failure
/// (writes would be rejected), not a silent warning. A volume that cannot be
/// measured is skipped, never reported healthy.
fn check_disk_space(runtime_root: &Path, min_free_bytes: u64) -> Check {
    let root = if runtime_root.is_dir() {
        runtime_root
    } else {
        runtime_root.parent().unwrap_or(runtime_root)
    };
    let probe = wind_platform::filesystem::OsSpaceProbe;
    let Some(available) = wind_platform::filesystem::SpaceProbe::available_bytes(&probe, root)
    else {
        return Check {
            status: CheckStatus::Skip,
            detail: format!("free space unknown at {}", root.display()),
        };
    };
    if available < min_free_bytes {
        return Check {
            status: CheckStatus::Fail,
            // The exact free-byte count drifts between runs, so the detail
            // states the floor (deterministic) instead of the measurement.
            detail: format!(
                "free space below the configured floor of {min_free_bytes} bytes at {}",
                root.display()
            ),
        };
    }
    Check {
        status: CheckStatus::Pass,
        detail: format!("at least {min_free_bytes} bytes free at {}", root.display()),
    }
}

/// Read-only storage check: never creates, migrates or locks the database.
fn check_storage(runtime_root: &Path, busy_timeout_ms: u64) -> Check {
    match wind_platform::database::inspect_storage(runtime_root, busy_timeout_ms) {
        Ok(inspection) => {
            if !inspection.database_present {
                return Check {
                    status: CheckStatus::Pass,
                    detail: format!(
                        "not initialized (no authority database at {})",
                        runtime_root.join("state").join("wind.db").display()
                    ),
                };
            }
            if inspection.schema_version > inspection.supported_version {
                return Check {
                    status: CheckStatus::Fail,
                    detail: format!(
                        "schema v{} is newer than supported v{}",
                        inspection.schema_version, inspection.supported_version
                    ),
                };
            }
            Check {
                status: CheckStatus::Pass,
                detail: format!(
                    "schema v{} (pending migrations: {}), journal_mode={}, foreign_keys={}, artifacts={}",
                    inspection.schema_version,
                    inspection.pending_migrations,
                    inspection.journal_mode.to_ascii_lowercase(),
                    inspection.foreign_keys,
                    inspection.artifact_metadata_rows
                ),
            }
        }
        Err(error) => Check {
            status: CheckStatus::Fail,
            detail: error.to_string(),
        },
    }
}

/// P28: report the workspace index scope without mutating anything. The scan
/// honours `SKIP_DIRS` and `.windignore`, so benchmark runs and virtualenvs
/// cannot contaminate the reported count. P9: when the index has been built,
/// the persisted files/symbols/edges/generation are reported too.
fn check_code_intelligence(workspace_root: &Path) -> Check {
    let indexable = match wind_adapters::intelligence::workspace::scan_workspace(workspace_root) {
        Ok(files) => files.len(),
        Err(error) => {
            return Check {
                status: CheckStatus::Fail,
                detail: error.to_string(),
            }
        }
    };
    match wind_adapters::intelligence::persistence::read_index_metadata(workspace_root) {
        Some(metadata) => Check {
            status: CheckStatus::Pass,
            detail: format!(
                "index READY; files={}; symbols={}; edges={}; generation={}; indexable now={indexable}",
                metadata.files, metadata.symbols, metadata.edges, metadata.generation
            ),
        },
        None => Check {
            status: CheckStatus::Pass,
            detail: format!("indexable files: {indexable}"),
        },
    }
}

fn check_schema(workspace_root: &Path) -> Check {
    let schemas_dir = workspace_root.join("schemas");
    if !schemas_dir.is_dir() {
        return Check {
            status: CheckStatus::Skip,
            detail: "schemas/ directory not present in this workspace".to_string(),
        };
    }
    let mut missing = Vec::new();
    let mut drift = Vec::new();
    for generated in crate::diagnostics::schema::generate_all() {
        let path = schemas_dir.join(generated.path);
        match fs::read_to_string(&path) {
            Ok(committed) => {
                if committed != generated.content {
                    drift.push(generated.path.to_string());
                }
            }
            Err(_) => missing.push(generated.path.to_string()),
        }
    }
    if missing.is_empty() && drift.is_empty() {
        Check {
            status: CheckStatus::Pass,
            detail: format!(
                "{} artifact(s) match canonical generation",
                crate::diagnostics::schema::generate_all().len()
            ),
        }
    } else {
        Check {
            status: CheckStatus::Fail,
            detail: format!("missing: {missing:?}; drift: {drift:?}"),
        }
    }
}

fn probe_writable(path: &Path) -> Result<(), String> {
    if path.exists() {
        if !path.is_dir() {
            return Err("runtime root exists but is not a directory".to_string());
        }
        let probe = path.join(format!(".wind-doctor-probe-{}", std::process::id()));
        fs::write(&probe, b"probe").map_err(|err| format!("not writable: {err}"))?;
        let _ = fs::remove_file(&probe);
        return Ok(());
    }
    let mut ancestor = path.parent();
    while let Some(candidate) = ancestor {
        if candidate.as_os_str().is_empty() {
            break;
        }
        if candidate.exists() {
            let probe = candidate.join(format!(".wind-doctor-probe-{}", std::process::id()));
            fs::write(&probe, b"probe")
                .map_err(|err| format!("parent {} is not writable: {err}", candidate.display()))?;
            let _ = fs::remove_file(&probe);
            return Ok(());
        }
        ancestor = candidate.parent();
    }
    Err("no existing ancestor directory to validate".to_string())
}

fn probe_command(program: &str, args: &[&str], optional_note: &str) -> Check {
    match Command::new(program).args(args).output() {
        Ok(output) if output.status.success() => {
            let version = String::from_utf8_lossy(&output.stdout).trim().to_string();
            Check {
                status: CheckStatus::Pass,
                detail: version,
            }
        }
        Ok(output) => Check {
            status: CheckStatus::Skip,
            detail: format!(
                "{program} present but returned {}; {optional_note}",
                output.status
            ),
        },
        Err(_) => Check {
            status: CheckStatus::Skip,
            detail: format!("{program} not found; {optional_note}"),
        },
    }
}
