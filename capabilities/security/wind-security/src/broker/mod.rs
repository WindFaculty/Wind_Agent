//! Capability + Policy + Execution Broker (Plan_v1 §PHASE 03).
//!
//! ```text
//! Agent -> Capability API -> Policy Engine -> Execution Broker -> Audit Log
//! ```
//! The agent names a typed [`Capability`]; the policy engine returns a
//! structured [`CapabilityDecision`] (`ALLOW` / `DENY` / `REQUIRE_APPROVAL`);
//! only an `ALLOW` reaches an effect, and every effect appends one entry to the
//! hash-chained [`AppendOnlyAuditLog`].
//!
//! The authority vocabulary lives in `wind-security`; the concrete process
//! containment is `wind-platform`'s managed runner (kill-on-close Job Object).

pub mod audit;
pub mod capability;
pub mod decision;
pub mod error;
pub mod file;
pub mod network;
pub mod process;

pub use audit::{
    verify_chain, verify_persisted, AppendOnlyAuditLog, AuditEntry, AuditError, AuditRecord,
    GENESIS_HASH,
};
pub use capability::{ApprovalRequirement, Capability, CapabilityRequest, RiskLevel};
pub use decision::{CapabilityDecision, CapabilityOutcome};
pub use error::BrokerError;
pub use file::{FileBroker, FilePolicy, FileZone};
pub use network::{NetworkBroker, NetworkPolicy};
pub use process::{
    default_registry, is_generic_shell, NetworkClass, ProcessBroker, TypedExecutable,
};

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use serde_json::Value;
use sha2::{Digest, Sha256};
use wind_kernel::{CancellationToken, Timestamp};
use wind_platform::process::{ProcessManager, ProcessOutcome};

/// Lowercase SHA-256 hex of arbitrary bytes.
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Authoritative validator for granted approvals.
pub trait ApprovalVerifier: Send + Sync {
    /// Check whether a granted approval exists for the exact request.
    fn verify_request(&self, token: &str, request: &CapabilityRequest) -> bool;

    /// Legacy resource-only validation is intentionally not sufficient.
    fn verify_approval(&self, _token: &str, _capability: Capability, _resource: &str) -> bool {
        false
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct GrantedApproval {
    token: String,
    request_digest: String,
    actor: String,
    session: Option<String>,
    task: Option<String>,
    capability: Capability,
    resource: String,
    expires_at: Timestamp,
}

/// In-memory authoritative registry of granted approvals.
#[derive(Default, Clone)]
pub struct GrantedApprovalRegistry {
    grants: Arc<RwLock<Vec<GrantedApproval>>>,
}

impl GrantedApprovalRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn grant(&self, token: impl Into<String>, request: &CapabilityRequest, ttl_seconds: i64) {
        let token = token.into();
        let Some(expires_at) = Timestamp::now_utc().plus_seconds(ttl_seconds.max(1)) else {
            return;
        };
        if let Ok(mut lock) = self.grants.write() {
            lock.retain(|grant| grant.token != token);
            lock.push(GrantedApproval {
                token,
                request_digest: request.request_digest.clone(),
                actor: request.actor.clone(),
                session: request.session.clone(),
                task: request.task.clone(),
                capability: request.capability,
                resource: request.resource.clone(),
                expires_at,
            });
        }
    }

    pub fn revoke(&self, token: &str) {
        if let Ok(mut lock) = self.grants.write() {
            lock.retain(|grant| grant.token != token);
        }
    }

    fn matches(grant: &GrantedApproval, token: &str, request: &CapabilityRequest) -> bool {
        grant.token == token
            && grant.request_digest == request.request_digest
            && grant.actor == request.actor
            && grant.session == request.session
            && grant.task == request.task
            && grant.capability == request.capability
            && grant.resource == request.resource
            && grant.expires_at > Timestamp::now_utc()
    }
}

impl ApprovalVerifier for GrantedApprovalRegistry {
    fn verify_request(&self, token: &str, request: &CapabilityRequest) -> bool {
        self.grants
            .read()
            .map(|lock| {
                lock.iter()
                    .any(|grant| Self::matches(grant, token, request))
            })
            .unwrap_or(false)
    }
}

/// The single entry point the agent is allowed to use. It composes the file,
/// process and network brokers and owns the append-only audit log.
pub struct CapabilityBroker {
    file: FileBroker,
    process: ProcessBroker,
    network: NetworkBroker,
    audit: Arc<Mutex<AppendOnlyAuditLog>>,
    /// Authoritative registry of granted approvals.
    approvals: Arc<GrantedApprovalRegistry>,
    /// When set, the audit chain is persisted to `audit.log` with a separate
    /// `audit.head` anchor so a truncated tail is detectable.
    audit_dir: Option<PathBuf>,
}

impl CapabilityBroker {
    pub fn new(
        file_policy: FilePolicy,
        registry: BTreeMap<String, TypedExecutable>,
        network_policy: NetworkPolicy,
    ) -> Self {
        Self::assemble(
            file_policy,
            registry,
            network_policy,
            AppendOnlyAuditLog::new(),
            None,
        )
    }

    /// Build a standard broker rooted at `root` with workspace read/write,
    /// default typed executable registry and provider network allowlist.
    pub fn permissive(root: impl AsRef<std::path::Path>) -> Self {
        let root = root.as_ref();
        let file_policy = FilePolicy::for_workspace(root);
        let registry = default_registry(root);
        let network_policy = NetworkPolicy::default_providers();
        Self::new(file_policy, registry, network_policy)
    }

    /// Build a broker whose audit chain is persisted to `audit_dir`
    /// (`audit.log` + `audit.head`). An existing chain is reloaded and verified
    /// before the first effect; a tampered or truncated chain is rejected.
    pub fn with_persistence(
        file_policy: FilePolicy,
        registry: BTreeMap<String, TypedExecutable>,
        network_policy: NetworkPolicy,
        audit_dir: &std::path::Path,
    ) -> Result<Self, BrokerError> {
        let audit = AppendOnlyAuditLog::open(audit_dir)
            .map_err(|error| BrokerError::Effect(error.to_string()))?;
        Ok(Self::assemble(
            file_policy,
            registry,
            network_policy,
            audit,
            Some(audit_dir.to_path_buf()),
        ))
    }

    fn assemble(
        file_policy: FilePolicy,
        registry: BTreeMap<String, TypedExecutable>,
        network_policy: NetworkPolicy,
        audit: AppendOnlyAuditLog,
        audit_dir: Option<PathBuf>,
    ) -> Self {
        Self {
            file: FileBroker::new(file_policy),
            process: ProcessBroker::new(
                registry,
                std::sync::Arc::new(ProcessManager::new("broker")),
            ),
            network: NetworkBroker::new(network_policy),
            audit: Arc::new(Mutex::new(audit)),
            approvals: Arc::new(GrantedApprovalRegistry::new()),
            audit_dir,
        }
    }

    /// Grant an approval token for one exact request.
    pub fn grant_approval(
        &self,
        token: impl Into<String>,
        request: &CapabilityRequest,
        ttl_seconds: i64,
    ) {
        self.approvals.grant(token, request, ttl_seconds);
    }

    pub fn consume_approval(&self, token: &str, request: &CapabilityRequest) -> bool {
        let mut lock = match self.approvals.grants.write() {
            Ok(lock) => lock,
            Err(_) => return false,
        };
        let Some(index) = lock
            .iter()
            .position(|grant| GrantedApprovalRegistry::matches(grant, token, request))
        else {
            return false;
        };
        lock.remove(index);
        true
    }

    /// The granted approval registry.
    pub fn approvals(&self) -> &Arc<GrantedApprovalRegistry> {
        &self.approvals
    }

    pub fn file(&self) -> &FileBroker {
        &self.file
    }

    pub fn process(&self) -> &ProcessBroker {
        &self.process
    }

    pub fn with_process_manager(mut self, processes: Arc<ProcessManager>) -> Self {
        self.process = self.process.with_process_manager(processes);
        self
    }

    pub fn process_manager(&self) -> Arc<ProcessManager> {
        self.process.process_manager()
    }

    pub fn scoped_for_workspace(&self, root: &Path) -> Self {
        Self {
            file: self.file.scoped_to(root),
            process: self.process.scoped_to(root),
            network: self.network.clone(),
            audit: Arc::clone(&self.audit),
            approvals: Arc::clone(&self.approvals),
            audit_dir: self.audit_dir.clone(),
        }
    }

    pub fn network(&self) -> &NetworkBroker {
        &self.network
    }

    pub fn process_status(
        &self,
        process_id: &str,
    ) -> Option<wind_platform::process::ProcessStatus> {
        self.process.status(process_id)
    }

    pub fn list_processes(&self) -> Vec<wind_platform::process::ProcessStatus> {
        self.process.list_owned()
    }

    pub fn send_process_stdin(
        &self,
        process_id: &str,
        bytes: &[u8],
    ) -> Result<(), wind_platform::PlatformError> {
        if self.process.status(process_id).is_none() {
            return Err(wind_platform::PlatformError::ProcessNotFound(
                process_id.to_string(),
            ));
        }
        self.process.send_stdin(process_id, bytes)
    }

    pub fn authorize_plugin(
        &self,
        actor: &str,
        executable: &std::path::Path,
        arguments: &[String],
    ) -> Result<CapabilityDecision, BrokerError> {
        let resource = executable.display().to_string();
        let decision = if !executable.is_absolute() || !executable.is_file() {
            CapabilityDecision::deny(
                Capability::ProcessRunTyped,
                resource.clone(),
                "deny.process.plugin_path",
                "plugin executable must be an existing absolute file",
                RiskLevel::Critical,
            )
        } else if crate::broker::process::is_generic_shell(
            executable
                .file_stem()
                .and_then(|name| name.to_str())
                .unwrap_or_default(),
        ) {
            CapabilityDecision::deny(
                Capability::ProcessRunTyped,
                resource.clone(),
                "deny.process.generic_shell",
                "generic shells are not valid integration plugins",
                RiskLevel::Critical,
            )
        } else {
            CapabilityDecision::allow(
                Capability::ProcessRunTyped,
                resource.clone(),
                "allow.process.plugin",
                "digest-pinned integration plugin",
                RiskLevel::High,
            )
        };
        let request = CapabilityRequest::new(
            actor,
            Capability::ProcessRunTyped,
            resource,
            serde_json::json!({"executable": executable.display().to_string(), "args": arguments}),
        );
        if let Err(error) = request.validate_digest(None) {
            return Err(error);
        }
        self.record(
            &request,
            "integration.plugin.launch",
            if decision.is_allow() {
                "AUTHORIZED"
            } else {
                "DENIED"
            },
            &decision,
            None,
        )?;
        if decision.is_allow() {
            Ok(decision)
        } else {
            Err(
                BrokerError::from_decision(&decision).unwrap_or(BrokerError::Effect(
                    "plugin authorization failed".to_string(),
                )),
            )
        }
    }

    pub fn audit_snapshot(&self) -> Vec<AuditEntry> {
        self.audit
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entries()
            .to_vec()
    }

    /// Verify the whole chain from genesis.
    pub fn verify_audit(&self) -> Result<(), AuditError> {
        self.audit
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .verify_chain()
    }

    /// Verify the persisted chain on disk when this broker was opened with
    /// persistence, otherwise the in-memory chain. The persisted check also
    /// compares the last entry against the independent `audit.head` anchor, so a
    /// chain with its tail cut off is reported as truncated.
    pub fn verify_persisted_audit(&self) -> Result<(), AuditError> {
        match &self.audit_dir {
            Some(dir) => verify_persisted(dir),
            None => self.verify_audit(),
        }
    }

    /// The directory the audit chain is persisted to, when persistence is on.
    pub fn audit_dir(&self) -> Option<&std::path::Path> {
        self.audit_dir.as_deref()
    }

    /// Evaluate a typed capability without performing any effect. This is the
    /// Policy Engine seam: the decision carries `rule_id`, `capability`,
    /// `resource`, `reason`, `risk` and `approval_requirement`.
    pub fn evaluate(&self, request: &CapabilityRequest) -> CapabilityDecision {
        if let Err(error) = request.validate_digest(None) {
            return CapabilityDecision::deny(
                request.capability,
                request.resource.clone(),
                "deny.request.digest",
                error.to_string(),
                RiskLevel::High,
            );
        }
        match request.capability {
            Capability::FileRead => {
                self.file
                    .evaluate_read(&request.resource)
                    .unwrap_or_else(|error| {
                        path_denied(Capability::FileRead, &request.resource, error)
                    })
            }
            Capability::FileWrite => {
                self.file
                    .evaluate_write(&request.resource)
                    .unwrap_or_else(|error| {
                        path_denied(Capability::FileWrite, &request.resource, error)
                    })
            }
            Capability::ProcessRunTyped => {
                let args = string_array(&request.arguments, "args");
                let timeout_ms = request.arguments.get("timeout_ms").and_then(Value::as_u64);
                match request.arguments.get("cwd").and_then(Value::as_str) {
                    Some(cwd) => {
                        let cwd_clean = cwd.strip_prefix(r"\\?\").unwrap_or(cwd);
                        match self.file.canonicalize(cwd_clean) {
                            Ok(canonical) => self.process.evaluate_full(
                                &request.resource,
                                &args,
                                &canonical,
                                timeout_ms,
                            ),
                            Err(error) => {
                                path_denied(Capability::ProcessRunTyped, &request.resource, error)
                            }
                        }
                    }
                    None => self.process.evaluate_without_cwd(&request.resource, &args),
                }
            }
            Capability::NetworkProviderRequest => self.network.evaluate_provider(&request.resource),
            Capability::BrowserAction => {
                let token = request
                    .arguments
                    .get("approval_id")
                    .or_else(|| request.arguments.get("approval_token"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if let Some(token) = token {
                    if self.approvals.verify_request(token, request) {
                        CapabilityDecision::allow(
                            Capability::BrowserAction,
                            request.resource.clone(),
                            "allow.browser.approved",
                            format!("browser action approved with verified token {token}"),
                            RiskLevel::High,
                        )
                    } else {
                        CapabilityDecision::deny(
                            Capability::BrowserAction,
                            request.resource.clone(),
                            "deny.browser.unverified_approval",
                            format!("approval token '{token}' is unverified, expired, or not granted for {}", request.resource),
                            RiskLevel::High,
                        )
                    }
                } else {
                    CapabilityDecision::require_approval(
                        Capability::BrowserAction,
                        request.resource.clone(),
                        "ask.browser.action",
                        "browser actions require user approval",
                        RiskLevel::High,
                        ApprovalRequirement::User,
                    )
                }
            }
            Capability::DesktopAction => {
                let token = request
                    .arguments
                    .get("approval_id")
                    .or_else(|| request.arguments.get("approval_token"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if let Some(token) = token {
                    if self.approvals.verify_request(token, request) {
                        CapabilityDecision::allow(
                            Capability::DesktopAction,
                            request.resource.clone(),
                            "allow.desktop.approved",
                            format!("desktop action approved with verified token {token}"),
                            RiskLevel::High,
                        )
                    } else {
                        CapabilityDecision::deny(
                            Capability::DesktopAction,
                            request.resource.clone(),
                            "deny.desktop.unverified_approval",
                            format!("approval token '{token}' is unverified, expired, or not granted for {}", request.resource),
                            RiskLevel::High,
                        )
                    }
                } else {
                    CapabilityDecision::require_approval(
                        Capability::DesktopAction,
                        request.resource.clone(),
                        "ask.desktop.action",
                        "desktop actions require user approval",
                        RiskLevel::High,
                        ApprovalRequirement::User,
                    )
                }
            }
            Capability::RemotePublish => {
                let token = request
                    .arguments
                    .get("approval_id")
                    .or_else(|| request.arguments.get("approval_token"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if let Some(token) = token {
                    if self.approvals.verify_request(token, request) {
                        CapabilityDecision::allow(
                            Capability::RemotePublish,
                            request.resource.clone(),
                            "allow.remote.approved",
                            format!("remote publish approved with verified token {token}"),
                            RiskLevel::Critical,
                        )
                    } else {
                        CapabilityDecision::deny(
                            Capability::RemotePublish,
                            request.resource.clone(),
                            "deny.remote.unverified_approval",
                            format!("approval token '{token}' is unverified, expired, or not granted for {}", request.resource),
                            RiskLevel::Critical,
                        )
                    }
                } else {
                    CapabilityDecision::require_approval(
                        Capability::RemotePublish,
                        request.resource.clone(),
                        "ask.remote.publish",
                        "publishing to a remote requires user approval",
                        RiskLevel::Critical,
                        ApprovalRequirement::User,
                    )
                }
            }
        }
    }

    /// Read a file through the broker. Only an `ALLOW` decision reads; the
    /// decision and the effect result are both audited.
    pub fn read_file(&self, request: &CapabilityRequest) -> Result<Vec<u8>, BrokerError> {
        self.check_digest(request, None, "file.read")?;
        self.expect(request, Capability::FileRead)?;
        let canonical = match self.file.canonicalize(&request.resource) {
            Ok(path) => path,
            Err(error) => {
                let decision = path_denied(Capability::FileRead, &request.resource, &error);
                self.record(request, "file.read", "DENIED", &decision, None)?;
                return Err(error);
            }
        };
        let decision = self.file.decide_read(&canonical);
        if let Some(error) = self.abort_if_not_allowed(request, "file.read", &decision) {
            return Err(error);
        }
        // TOCTOU: re-resolve and re-decide immediately before the effect.
        let decision = self.recheck(request, "file.read", &canonical, false)?;
        match self.file.read_canonical(&canonical, &decision) {
            Ok(bytes) => {
                self.record(request, "file.read", "SUCCEEDED", &decision, None)?;
                Ok(bytes)
            }
            Err(error) => {
                self.record(request, "file.read", "FAILED", &decision, None)?;
                Err(error)
            }
        }
    }

    pub fn read_file_optional(
        &self,
        request: &CapabilityRequest,
    ) -> Result<Option<Vec<u8>>, BrokerError> {
        self.check_digest(request, None, "file.read")?;
        self.expect(request, Capability::FileRead)?;
        let canonical = match self.file.canonicalize(&request.resource) {
            Ok(path) => path,
            Err(error) => {
                let decision = path_denied(Capability::FileRead, &request.resource, &error);
                self.record(request, "file.read", "DENIED", &decision, None)?;
                return Err(error);
            }
        };
        let decision = self.file.decide_read(&canonical);
        if let Some(error) = self.abort_if_not_allowed(request, "file.read", &decision) {
            return Err(error);
        }
        let decision = self.recheck(request, "file.read", &canonical, false)?;
        if !canonical.is_file() {
            self.record(request, "file.read", "NOT_FOUND", &decision, None)?;
            return Ok(None);
        }
        match self.file.read_canonical(&canonical, &decision) {
            Ok(bytes) => {
                self.record(request, "file.read", "SUCCEEDED", &decision, None)?;
                Ok(Some(bytes))
            }
            Err(error) => {
                self.record(request, "file.read", "FAILED", &decision, None)?;
                Err(error)
            }
        }
    }

    /// Write a file through the broker. Only an `ALLOW` decision writes.
    pub fn write_file(
        &self,
        request: &CapabilityRequest,
        bytes: &[u8],
    ) -> Result<PathBuf, BrokerError> {
        self.check_digest(request, Some(bytes), "file.write")?;
        self.expect(request, Capability::FileWrite)?;
        let canonical = match self.file.canonicalize(&request.resource) {
            Ok(path) => path,
            Err(error) => {
                let decision = path_denied(Capability::FileWrite, &request.resource, &error);
                self.record(request, "file.write", "DENIED", &decision, None)?;
                return Err(error);
            }
        };
        let decision = self.file.decide_write(&canonical);
        if let Some(error) = self.abort_if_not_allowed(request, "file.write", &decision) {
            return Err(error);
        }
        // TOCTOU: re-resolve and re-decide immediately before the effect.
        let decision = self.recheck(request, "file.write", &canonical, true)?;
        match self.file.write_canonical(&canonical, bytes, &decision) {
            Ok(()) => {
                self.record(request, "file.write", "SUCCEEDED", &decision, None)?;
                Ok(canonical)
            }
            Err(error) => {
                self.record(request, "file.write", "FAILED", &decision, None)?;
                Err(error)
            }
        }
    }

    /// Run a registered typed executable through the broker. Only an `ALLOW`
    /// decision runs; the process is contained by a Job Object with
    /// kill-on-close.
    pub fn run_typed(
        &self,
        request: &CapabilityRequest,
        cancel: &CancellationToken,
    ) -> Result<ProcessOutcome, BrokerError> {
        self.check_digest(request, None, "process.run_typed")?;
        self.expect(request, Capability::ProcessRunTyped)?;
        let args = string_array(&request.arguments, "args");
        let cwd = request
            .arguments
            .get("cwd")
            .and_then(Value::as_str)
            .map(str::to_string);
        let cwd_canonical = match cwd {
            Some(path) => match self.file.canonicalize(&path) {
                Ok(canonical) => canonical,
                Err(error) => {
                    let decision =
                        path_denied(Capability::ProcessRunTyped, &request.resource, &error);
                    self.record(request, "process.run_typed", "DENIED", &decision, None)?;
                    return Err(error);
                }
            },
            None => self
                .process
                .registry()
                .get(&request.resource)
                .map(|entry| entry.cwd_root.clone())
                .unwrap_or_else(|| self.file.policy().workspace_root.clone()),
        };
        let decision = self
            .process
            .evaluate(&request.resource, &args, &cwd_canonical);
        if let Some(error) = self.abort_if_not_allowed(request, "process.run_typed", &decision) {
            return Err(error);
        }
        match self
            .process
            .run(&request.resource, &args, &cwd_canonical, cancel)
        {
            Ok(outcome) => {
                self.record(request, "process.run_typed", "SUCCEEDED", &decision, None)?;
                Ok(outcome)
            }
            Err(error) => {
                self.record(request, "process.run_typed", "FAILED", &decision, None)?;
                Err(error)
            }
        }
    }

    pub fn run_typed_spec(
        &self,
        request: &CapabilityRequest,
        spec: &wind_platform::process::ProcessSpec,
        cancel: &CancellationToken,
    ) -> Result<ProcessOutcome, BrokerError> {
        self.check_digest(request, None, "process.run_typed")?;
        self.expect(request, Capability::ProcessRunTyped)?;
        let args = string_array(&request.arguments, "args");
        let cwd = spec
            .cwd
            .to_str()
            .ok_or_else(|| BrokerError::Path("process cwd is not valid UTF-8".to_string()))?;
        let cwd = cwd.strip_prefix(r"\\?\").unwrap_or(cwd);
        let canonical = self.file.canonicalize(cwd)?;
        let timeout = spec
            .timeout_ms
            .or_else(|| request.arguments.get("timeout_ms").and_then(Value::as_u64));
        let decision = self
            .process
            .evaluate_full(&request.resource, &args, &canonical, timeout);
        if let Some(error) = self.abort_if_not_allowed(request, "process.run_typed", &decision) {
            return Err(error);
        }
        match self.process.run_authorized(
            &request.resource,
            &args,
            &canonical,
            timeout,
            spec.stdin.clone(),
            spec.sandbox.clone(),
            spec.output_cap_bytes,
            cancel,
        ) {
            Ok(outcome) => {
                let result = match outcome.state {
                    wind_platform::process::ProcessState::Cancelled => "CANCELLED",
                    wind_platform::process::ProcessState::Exited
                        if outcome.exit_code == Some(0) =>
                    {
                        "SUCCEEDED"
                    }
                    _ => "FAILED",
                };
                self.record(request, "process.run_typed", result, &decision, None)?;
                Ok(outcome)
            }
            Err(error) => {
                self.record(request, "process.run_typed", "FAILED", &decision, None)?;
                Err(error)
            }
        }
    }

    /// Decide and audit an LLM provider request. The router performs the actual
    /// connection; the broker owns the decision.
    pub fn provider_request(&self, request: &CapabilityRequest) -> CapabilityDecision {
        if let Err(error) = request.validate_digest(None) {
            let decision = CapabilityDecision::deny(
                request.capability,
                request.resource.clone(),
                "deny.request.digest",
                error.to_string(),
                RiskLevel::High,
            );
            let _ = self.record(
                request,
                "network.provider_request",
                "DENIED",
                &decision,
                None,
            );
            return decision;
        }
        let decision = self.network.evaluate_provider(&request.resource);
        let result = if decision.is_allow() {
            "AUTHORIZED"
        } else {
            "DENIED"
        };
        if let Err(error) =
            self.record(request, "network.provider_request", result, &decision, None)
        {
            // Fail closed: an allowed request whose audit write failed is
            // reported as a denial rather than silently un-audited.
            return CapabilityDecision::deny(
                request.capability,
                request.resource.clone(),
                "deny.audit.unavailable",
                error.to_string(),
                RiskLevel::Critical,
            );
        }
        decision
    }

    /// Reject a request whose carried digest does not match its content before
    /// any policy evaluation or effect.
    fn check_digest(
        &self,
        request: &CapabilityRequest,
        payload: Option<&[u8]>,
        effect: &str,
    ) -> Result<(), BrokerError> {
        if let Err(error) = request.validate_digest(payload) {
            let decision = CapabilityDecision::deny(
                request.capability,
                request.resource.clone(),
                "deny.request.digest",
                error.to_string(),
                RiskLevel::High,
            );
            self.record(request, effect, "DENIED", &decision, None)?;
            return Err(error);
        }
        Ok(())
    }

    /// Re-resolve and re-decide the target immediately before the effect, so a
    /// reparse point or parent swapped after the first decision cannot redirect
    /// it (TOCTOU).
    fn recheck(
        &self,
        request: &CapabilityRequest,
        effect: &str,
        canonical: &std::path::Path,
        write: bool,
    ) -> Result<CapabilityDecision, BrokerError> {
        let fresh = match self.file.revalidate(&request.resource, canonical, write) {
            Ok(decision) => decision,
            Err(error) => {
                let decision = path_denied(request.capability, &request.resource, &error);
                self.record(request, effect, "DENIED", &decision, None)?;
                return Err(error);
            }
        };
        if let Some(error) = self.abort_if_not_allowed(request, effect, &fresh) {
            return Err(error);
        }
        Ok(fresh)
    }

    fn expect(
        &self,
        request: &CapabilityRequest,
        capability: Capability,
    ) -> Result<(), BrokerError> {
        if request.capability != capability {
            return Err(BrokerError::Effect(format!(
                "request capability {} is not {}",
                request.capability.as_str(),
                capability.as_str()
            )));
        }
        Ok(())
    }

    /// Record a non-ALLOW decision and return the error that aborts the effect.
    fn abort_if_not_allowed(
        &self,
        request: &CapabilityRequest,
        effect: &str,
        decision: &CapabilityDecision,
    ) -> Option<BrokerError> {
        if decision.is_allow() {
            let token = request
                .arguments
                .get("approval_id")
                .or_else(|| request.arguments.get("approval_token"))
                .and_then(Value::as_str);
            if let Some(token) = token {
                if !self.consume_approval(token, request) {
                    return Some(BrokerError::ApprovalRequired {
                        rule_id: "approval.consumed".to_string(),
                        reason: "approval is expired, revoked, or already consumed".to_string(),
                    });
                }
            }
            return None;
        }
        let denial = BrokerError::from_decision(decision)?;
        let result = match decision.decision {
            CapabilityOutcome::Deny => "DENIED",
            CapabilityOutcome::RequireApproval => "APPROVAL_REQUIRED",
            CapabilityOutcome::Allow => "SUCCEEDED",
        };
        // A failed audit write is itself a fail-closed condition.
        if let Err(error) = self.record(request, effect, result, decision, None) {
            return Some(error);
        }
        Some(denial)
    }

    /// Append one audit record for a dispatch the pipeline performed outside
    /// this broker (a tool effect the broker only observed). Fail closed: a
    /// durable write failure is returned, never swallowed.
    pub fn record_external(
        &self,
        request: &CapabilityRequest,
        effect: &str,
        result: &str,
        decision: &CapabilityDecision,
    ) -> Result<(), BrokerError> {
        request.validate_digest(None)?;
        if decision.capability != request.capability {
            return Err(BrokerError::Effect(
                "audit decision capability does not match the request".to_string(),
            ));
        }
        if result == "SUCCEEDED" && !decision.is_allow() {
            return Err(BrokerError::Effect(
                "successful audit result requires an ALLOW decision".to_string(),
            ));
        }
        let approval = request
            .arguments
            .get("approval_id")
            .or_else(|| request.arguments.get("approval_token"))
            .and_then(Value::as_str);
        self.record(request, effect, result, decision, approval)
    }

    fn record(
        &self,
        request: &CapabilityRequest,
        effect: &str,
        result: &str,
        decision: &CapabilityDecision,
        approval: Option<&str>,
    ) -> Result<(), BrokerError> {
        let record = AuditRecord {
            timestamp: Timestamp::now_utc(),
            session: request.session.clone(),
            task: request.task.clone(),
            actor: request.actor.clone(),
            capability: request.capability.as_str().to_string(),
            request_digest: request.request_digest.clone(),
            policy_decision: decision.decision.as_str().to_string(),
            approval: approval.map(str::to_string),
            effect: effect.to_string(),
            result: result.to_string(),
        };
        self.audit
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .append(record)
            .map(|_| ())
            .map_err(|error| BrokerError::Effect(format!("audit write failed: {error}")))
    }
}

fn path_denied(
    capability: Capability,
    resource: &str,
    error: impl std::fmt::Display,
) -> CapabilityDecision {
    CapabilityDecision::deny(
        capability,
        resource.to_string(),
        "deny.file.path",
        error.to_string(),
        RiskLevel::High,
    )
}

fn string_array(arguments: &Value, key: &str) -> Vec<String> {
    arguments
        .get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}
