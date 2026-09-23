//! Operational runbook: diagnostic export and the six realistic incident
//! handlers (WP14 item 3 / plan §5).
//!
//! The exporter is the *only* supported way to move state to a support bundle,
//! so it is responsible for a guarantee the rest of the system relies on: no
//! secret, credential, token, cookie or password ever leaves as itself. Every
//! field is redacted to `[REDACTED]` when its name or value looks like key
//! material, and the count of redactions is reported rather than hidden.
//!
//! The runbook then covers the six incidents an operator meets in daily use:
//! a hung task, an exhausted quota (`429`), an expired login, a nearly full
//! disk, protocol/version skew and a provider outage. Each handler is a finite,
//! recorded action list — never a silent retry.

use serde::{Deserialize, Serialize};
use wind_kernel::string_enum;

use crate::bootstrap::{DiagnosticEntry, DiagnosticStatus};

/// The low-disk reserve floor: below this the bundle stops large writes.
pub const MIN_FREE_DISK_BYTES: u64 = 10 * 1024 * 1024 * 1024;

string_enum!(
    /// The six incidents the runbook covers.
    RunbookIncident {
        HungTask => "HUNG_TASK",
        QuotaExhausted => "QUOTA_EXHAUSTED",
        SessionExpired => "SESSION_EXPIRED",
        LowDisk => "LOW_DISK",
        VersionSkew => "VERSION_SKEW",
        ProviderOutage => "PROVIDER_OUTAGE",
    }
);

string_enum!(
    /// A concrete action an incident handler prescribes.
    RunbookAction {
        WatchdogCancel => "WATCHDOG_CANCEL",
        ParkTask => "PARK_TASK",
        ReleaseWorkerSlot => "RELEASE_WORKER_SLOT",
        AwaitBackoff => "AWAIT_BACKOFF",
        RequestRelogin => "REQUEST_RELOGIN",
        WarnLowDisk => "WARN_LOW_DISK",
        PauseLargeWrites => "PAUSE_LARGE_WRITES",
        CheckProtocolCompatibility => "CHECK_PROTOCOL_COMPATIBILITY",
        SwitchFallbackModel => "SWITCH_FALLBACK_MODEL",
        ExportDiagnostics => "EXPORT_DIAGNOSTICS",
    }
);

/// Raw diagnostic inputs. Any of the probe details may contain a secret; the
/// exporter redacts them before they reach the report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiagnosticInput {
    pub release_version: String,
    pub schema_version: u64,
    pub disk_total_bytes: u64,
    pub disk_free_bytes: u64,
    pub quota_limit_usd: f64,
    pub quota_spent_usd: f64,
    pub active_tasks: Vec<String>,
    pub probes: Vec<DiagnosticEntry>,
}

impl DiagnosticInput {
    pub fn new(release_version: impl Into<String>, schema_version: u64) -> Self {
        Self {
            release_version: release_version.into(),
            schema_version,
            disk_total_bytes: 0,
            disk_free_bytes: 0,
            quota_limit_usd: 0.0,
            quota_spent_usd: 0.0,
            active_tasks: Vec::new(),
            probes: Vec::new(),
        }
    }

    pub fn with_storage(mut self, total: u64, free: u64) -> Self {
        self.disk_total_bytes = total;
        self.disk_free_bytes = free;
        self
    }

    pub fn with_quota(mut self, limit: f64, spent: f64) -> Self {
        self.quota_limit_usd = limit;
        self.quota_spent_usd = spent;
        self
    }

    pub fn with_active_tasks(mut self, tasks: Vec<String>) -> Self {
        self.active_tasks = tasks;
        self
    }

    pub fn with_probe(
        mut self,
        name: impl Into<String>,
        status: DiagnosticStatus,
        detail: impl Into<String>,
    ) -> Self {
        self.probes.push(DiagnosticEntry {
            name: name.into(),
            status,
            detail: detail.into(),
        });
        self
    }
}

/// A redacted support bundle with the observed metrics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SystemDiagnostics {
    pub release_version: String,
    pub schema_version: u64,
    pub entries: Vec<DiagnosticEntry>,
    pub redactions: u32,
    pub disk_total_bytes: u64,
    pub disk_free_bytes: u64,
    pub disk_low: bool,
    pub quota_limit_usd: String,
    pub quota_spent_usd: String,
    pub active_tasks: usize,
}

/// Renders secrets to `[REDACTED]` and assembles a support bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticExporter {
    min_free_bytes: u64,
}

impl Default for DiagnosticExporter {
    fn default() -> Self {
        Self::new(MIN_FREE_DISK_BYTES)
    }
}

impl DiagnosticExporter {
    pub fn new(min_free_bytes: u64) -> Self {
        Self { min_free_bytes }
    }

    pub fn min_free_bytes(&self) -> u64 {
        self.min_free_bytes
    }

    pub fn export(&self, input: &DiagnosticInput) -> SystemDiagnostics {
        let mut entries = Vec::new();
        let mut redactions = 0u32;
        let push = |entries: &mut Vec<DiagnosticEntry>,
                    redactions: &mut u32,
                    name: String,
                    status: DiagnosticStatus,
                    detail: String| {
            let safe = redact(&name, &detail);
            if safe != detail {
                *redactions += 1;
            }
            entries.push(DiagnosticEntry {
                name,
                status,
                detail: safe,
            });
        };

        push(
            &mut entries,
            &mut redactions,
            "release.version".to_string(),
            DiagnosticStatus::Ok,
            input.release_version.clone(),
        );
        push(
            &mut entries,
            &mut redactions,
            "release.schema_version".to_string(),
            DiagnosticStatus::Ok,
            input.schema_version.to_string(),
        );
        let disk_low = input.disk_free_bytes < self.min_free_bytes;
        push(
            &mut entries,
            &mut redactions,
            "storage.disk_free_bytes".to_string(),
            if disk_low {
                DiagnosticStatus::Warn
            } else {
                DiagnosticStatus::Ok
            },
            format!(
                "{} free of {}",
                input.disk_free_bytes, input.disk_total_bytes
            ),
        );
        let quota_exhausted =
            input.quota_limit_usd > 0.0 && input.quota_spent_usd >= input.quota_limit_usd;
        push(
            &mut entries,
            &mut redactions,
            "router.quota_usd".to_string(),
            if quota_exhausted {
                DiagnosticStatus::Warn
            } else {
                DiagnosticStatus::Ok
            },
            format!(
                "{:.4} spent of {:.4}",
                input.quota_spent_usd, input.quota_limit_usd
            ),
        );
        push(
            &mut entries,
            &mut redactions,
            "scheduler.active_tasks".to_string(),
            DiagnosticStatus::Ok,
            input.active_tasks.join(", "),
        );
        for probe in &input.probes {
            push(
                &mut entries,
                &mut redactions,
                probe.name.clone(),
                probe.status,
                probe.detail.clone(),
            );
        }

        SystemDiagnostics {
            release_version: input.release_version.clone(),
            schema_version: input.schema_version,
            entries,
            redactions,
            disk_total_bytes: input.disk_total_bytes,
            disk_free_bytes: input.disk_free_bytes,
            disk_low,
            quota_limit_usd: format!("{:.4}", input.quota_limit_usd),
            quota_spent_usd: format!("{:.4}", input.quota_spent_usd),
            active_tasks: input.active_tasks.len(),
        }
    }

    pub fn to_json(&self, report: &SystemDiagnostics) -> serde_json::Value {
        serde_json::to_value(report).unwrap_or(serde_json::Value::Null)
    }
}

/// Facts the runbook established about the current environment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunbookContext {
    pub active_task: Option<String>,
    pub hung_for_ms: u64,
    pub quota_spent_usd: String,
    pub quota_limit_usd: String,
    pub session_expired: bool,
    pub disk_free_bytes: u64,
    pub disk_reserve_bytes: u64,
    pub runtime_protocol: u32,
    pub router_protocol: u32,
    pub primary_provider_available: bool,
    pub fallback_provider: Option<String>,
    pub backoff_ms: u64,
}

impl Default for RunbookContext {
    fn default() -> Self {
        Self {
            active_task: None,
            hung_for_ms: 0,
            quota_spent_usd: "0".to_string(),
            quota_limit_usd: "20".to_string(),
            session_expired: false,
            disk_free_bytes: u64::MAX,
            disk_reserve_bytes: MIN_FREE_DISK_BYTES,
            runtime_protocol: 1,
            router_protocol: 1,
            primary_provider_available: true,
            fallback_provider: None,
            backoff_ms: 0,
        }
    }
}

/// The recorded outcome of one incident.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IncidentResolution {
    pub incident: RunbookIncident,
    pub actions: Vec<RunbookAction>,
    pub resolved: bool,
    pub parked_task: Option<String>,
    pub fallback_provider: Option<String>,
    pub note: String,
}

/// The operations runbook: handlers plus the diagnostic exporter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperationalRunbook {
    exporter: DiagnosticExporter,
    pub watchdog_timeout_ms: u64,
}

impl Default for OperationalRunbook {
    fn default() -> Self {
        Self {
            exporter: DiagnosticExporter::default(),
            watchdog_timeout_ms: 120_000,
        }
    }
}

impl OperationalRunbook {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn exporter(&self) -> &DiagnosticExporter {
        &self.exporter
    }

    pub fn export_diagnostics(&self, input: &DiagnosticInput) -> SystemDiagnostics {
        self.exporter.export(input)
    }

    /// Handle one incident with a finite, recorded action list.
    pub fn handle(
        &self,
        incident: RunbookIncident,
        context: &RunbookContext,
    ) -> IncidentResolution {
        match incident {
            RunbookIncident::HungTask => {
                if context.hung_for_ms >= self.watchdog_timeout_ms {
                    IncidentResolution {
                        incident,
                        actions: vec![RunbookAction::WatchdogCancel],
                        resolved: true,
                        parked_task: context.active_task.clone(),
                        fallback_provider: None,
                        note: "watchdog cancelled the hung task; worker slot released".to_string(),
                    }
                } else {
                    IncidentResolution {
                        incident,
                        actions: vec![RunbookAction::ExportDiagnostics],
                        resolved: false,
                        parked_task: None,
                        fallback_provider: None,
                        note: "task is still within the watchdog timeout".to_string(),
                    }
                }
            }
            RunbookIncident::QuotaExhausted => IncidentResolution {
                incident,
                actions: vec![
                    RunbookAction::ParkTask,
                    RunbookAction::ReleaseWorkerSlot,
                    RunbookAction::AwaitBackoff,
                ],
                resolved: true,
                parked_task: context.active_task.clone(),
                fallback_provider: None,
                note: format!(
                    "quota reached; task parked and worker slot released for {} ms backoff",
                    context.backoff_ms
                ),
            },
            RunbookIncident::SessionExpired => IncidentResolution {
                incident,
                actions: vec![RunbookAction::RequestRelogin],
                resolved: context.session_expired,
                parked_task: None,
                fallback_provider: None,
                note: "interactive re-login required; no cookie or credential is exported"
                    .to_string(),
            },
            RunbookIncident::LowDisk => {
                let low = context.disk_free_bytes < context.disk_reserve_bytes;
                IncidentResolution {
                    incident,
                    actions: if low {
                        vec![RunbookAction::WarnLowDisk, RunbookAction::PauseLargeWrites]
                    } else {
                        vec![RunbookAction::WarnLowDisk]
                    },
                    resolved: low,
                    parked_task: None,
                    fallback_provider: None,
                    note: if low {
                        "disk below reserve; video/render writes paused until space is freed"
                            .to_string()
                    } else {
                        "disk is above the reserve floor".to_string()
                    },
                }
            }
            RunbookIncident::VersionSkew => {
                let compatible =
                    protocol_compatible(context.runtime_protocol, context.router_protocol);
                IncidentResolution {
                    incident,
                    actions: vec![RunbookAction::CheckProtocolCompatibility],
                    resolved: compatible,
                    parked_task: None,
                    fallback_provider: None,
                    note: if compatible {
                        "protocol versions are compatible within one minor version".to_string()
                    } else {
                        "protocol versions are incompatible; align runtime and router".to_string()
                    },
                }
            }
            RunbookIncident::ProviderOutage => match (
                &context.primary_provider_available,
                &context.fallback_provider,
            ) {
                (true, _) => IncidentResolution {
                    incident,
                    actions: vec![RunbookAction::ExportDiagnostics],
                    resolved: true,
                    parked_task: None,
                    fallback_provider: None,
                    note: "primary provider is available".to_string(),
                },
                (false, Some(fallback)) => IncidentResolution {
                    incident,
                    actions: vec![RunbookAction::SwitchFallbackModel],
                    resolved: true,
                    parked_task: None,
                    fallback_provider: Some(fallback.clone()),
                    note: format!("primary provider unavailable; switched to {fallback}"),
                },
                (false, None) => IncidentResolution {
                    incident,
                    actions: vec![RunbookAction::ExportDiagnostics],
                    resolved: false,
                    parked_task: None,
                    fallback_provider: None,
                    note: "primary provider unavailable and no fallback is configured".to_string(),
                },
            },
        }
    }
}

/// Two protocol versions are compatible when equal or one minor apart.
pub fn protocol_compatible(a: u32, b: u32) -> bool {
    a == b || (a.min(b) >= 1 && a.abs_diff(b) == 1)
}

fn secret_like_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        "secret",
        "token",
        "password",
        "passwd",
        "api_key",
        "apikey",
        "credential",
        "private_key",
        "bearer",
        "cookie",
        "session",
        "auth",
        "access_key",
        "client_secret",
        "refresh",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn secret_like_value(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    if [
        "bearer ",
        "token=",
        "password=",
        "api_key=",
        "apikey=",
        "cookie:",
        "set-cookie",
        "authorization:",
        "sessionid=",
        "session_id=",
        "secret=",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
    {
        return true;
    }
    // A key-like token that starts with a provider prefix (`sk-`, `sk_`, `pk-`).
    let key_prefix = value
        .split(|character: char| {
            character.is_whitespace() || matches!(character, ',' | ';' | '"' | '\'' | '=')
        })
        .any(|token| {
            let token = token.trim().to_ascii_lowercase();
            token.starts_with("sk-") || token.starts_with("sk_") || token.starts_with("pk-")
        });
    if key_prefix {
        return true;
    }
    // A long alphanumeric run is treated as key material (hashes, JWTs, keys).
    value
        .split(|character: char| !character.is_ascii_alphanumeric())
        .any(|token| token.len() >= 32)
}

/// Redact one detail; safe values pass through unchanged.
pub fn redact(name: &str, value: &str) -> String {
    if secret_like_name(name) || secret_like_value(value) {
        "[REDACTED]".to_string()
    } else {
        value.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostics_redact_every_secret_shape() {
        let exporter = DiagnosticExporter::default();
        let input = DiagnosticInput::new("1.0.0", 2)
            .with_storage(2_000, 500)
            .with_quota(20.0, 20.0)
            .with_active_tasks(vec!["task-1".to_string()])
            .with_probe("router.api_key", DiagnosticStatus::Ok, "sk-live-abcdef")
            .with_probe("edge.cookie", DiagnosticStatus::Ok, "sessionid=abc123")
            .with_probe("auth.password", DiagnosticStatus::Ok, "hunter2")
            .with_probe("storage.path", DiagnosticStatus::Ok, "C:/WindAgent/.wind");
        let report = exporter.export(&input);
        assert_eq!(report.redactions, 3);
        assert!(report.disk_low);
        let secret_entries: Vec<&DiagnosticEntry> = report
            .entries
            .iter()
            .filter(|entry| entry.detail == "[REDACTED]")
            .collect();
        assert_eq!(secret_entries.len(), 3);
        assert!(report
            .entries
            .iter()
            .any(|entry| entry.name == "storage.path" && entry.detail == "C:/WindAgent/.wind"));
    }

    #[test]
    fn the_six_incidents_have_finite_resolutions() {
        let runbook = OperationalRunbook::new();
        let hung = runbook.handle(
            RunbookIncident::HungTask,
            &RunbookContext {
                active_task: Some("task-1".to_string()),
                hung_for_ms: 200_000,
                ..Default::default()
            },
        );
        assert!(hung.resolved);
        assert_eq!(hung.actions, vec![RunbookAction::WatchdogCancel]);

        let quota = runbook.handle(RunbookIncident::QuotaExhausted, &RunbookContext::default());
        assert!(quota.actions.contains(&RunbookAction::ParkTask));
        assert!(quota.actions.contains(&RunbookAction::ReleaseWorkerSlot));

        let login = runbook.handle(
            RunbookIncident::SessionExpired,
            &RunbookContext {
                session_expired: true,
                ..Default::default()
            },
        );
        assert_eq!(login.actions, vec![RunbookAction::RequestRelogin]);

        let disk = runbook.handle(
            RunbookIncident::LowDisk,
            &RunbookContext {
                disk_free_bytes: 1,
                ..Default::default()
            },
        );
        assert!(disk.actions.contains(&RunbookAction::PauseLargeWrites));

        let skew = runbook.handle(
            RunbookIncident::VersionSkew,
            &RunbookContext {
                runtime_protocol: 1,
                router_protocol: 3,
                ..Default::default()
            },
        );
        assert!(!skew.resolved);

        let outage = runbook.handle(
            RunbookIncident::ProviderOutage,
            &RunbookContext {
                primary_provider_available: false,
                fallback_provider: Some("deepseek".to_string()),
                ..Default::default()
            },
        );
        assert!(outage.resolved);
        assert_eq!(outage.fallback_provider.as_deref(), Some("deepseek"));
    }
}
