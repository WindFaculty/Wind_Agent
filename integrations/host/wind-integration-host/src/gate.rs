//! The single execution gate (WA05.P2.T1).
//!
//! Every app tool, MCP call, script and skill dispatches through this one
//! pipeline:
//!
//! ```text
//! validate -> persist -> resolve identity -> authorize -> lease -> revalidate
//! -> PREPARED/DISPATCHING -> invoke -> receipt -> verify -> evidence -> invalidate
//! ```
//!
//! The gate owns the ordering and the failure semantics. Adapters own only the
//! mechanics of one integration; they are never reachable from a planner or a
//! renderer without passing through here.

use wind_integration_sdk::{
    plan_replay, AdapterCall, AdapterError, AdapterObservation, AdapterOutcome, EffectClass,
    EffectStatus, IntegrationAdapter, IntegrationError, Receipt, ReceiptStatus, SafeDiagnostics,
    ToolDefinition,
};
use wind_kernel::Timestamp;
use wind_security::grants::{
    check as check_grant, revalidate as revalidate_grant, EffectAuthorization, GrantDecision,
    GrantRequirement, GrantScope, GrantSet, Revalidation,
};
use wind_workspace::resources::identity::{canonicalize, ResourceError, ResourceKind};
use wind_workspace::resources::lease::{
    LeaseGrant, LeaseRequest, ResourceArbiter, ResourceScope as LeaseScope,
};

use crate::store::{GateStore, MemoryGateStore, OperationRecord, StoreError};

/// Attempts allowed before an effect class forbids more retries.
pub const MAX_ATTEMPTS: u32 = 3;

/// Default claim generation for a dispatch that does not carry one.
pub const DEFAULT_GENERATION: u64 = 1;

wind_kernel::string_enum!(
    /// Ordered phases of the gate pipeline.
    GatePhase {
        Received => "RECEIVED",
        Validated => "VALIDATED",
        Persisted => "PERSISTED",
        IdentityResolved => "IDENTITY_RESOLVED",
        Authorized => "AUTHORIZED",
        Leased => "LEASED",
        Revalidated => "REVALIDATED",
        Prepared => "PREPARED",
        Dispatching => "DISPATCHING",
        Invoked => "INVOKED",
        Receipted => "RECEIPTED",
        Verified => "VERIFIED",
        EvidenceRecorded => "EVIDENCE_RECORDED",
        Invalidated => "INVALIDATED",
        Denied => "DENIED",
        Failed => "FAILED",
    }
);

/// Authorization and identity inputs for one dispatch.
#[derive(Debug, Clone)]
pub struct GateContext {
    /// Worker/assignment identity that owns the leases.
    pub holder: String,
    /// Monotonic claim generation; a stale owner can never overwrite a newer
    /// claim on the same operation.
    pub generation: u64,
    pub grants: GrantSet,
    pub now_ms: u64,
    pub ttl_ms: u64,
    pub deadline_ms: Option<u64>,
}

impl GateContext {
    pub fn new(holder: impl Into<String>, grants: GrantSet, now_ms: u64) -> Self {
        Self {
            holder: holder.into(),
            generation: DEFAULT_GENERATION,
            grants,
            now_ms,
            ttl_ms: 60_000,
            deadline_ms: None,
        }
    }

    pub fn with_generation(mut self, generation: u64) -> Self {
        self.generation = generation.max(1);
        self
    }
}

/// One dispatch request after the host resolved the pinned tool.
#[derive(Debug, Clone)]
pub struct GateRequest {
    pub operation_id: String,
    pub attempt_id: String,
    pub integration_id: String,
    pub tool: ToolDefinition,
    pub arguments: serde_json::Value,
}

/// Successful (or reconciled) gate outcome.
#[derive(Debug, Clone)]
pub struct GateOutcome {
    pub receipt: Receipt,
    /// Neutral tool output (redacted observation payload), never secrets.
    pub output: serde_json::Value,
    pub phases: Vec<GatePhase>,
    pub lease_ids: Vec<String>,
    pub retained_leases: bool,
    pub deduplicated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GateError {
    #[error(transparent)]
    Integration(#[from] IntegrationError),
    #[error("permission denied for {resource}: {reason}")]
    PermissionDenied { resource: String, reason: String },
    #[error("unknown resource kind {0:?}")]
    UnknownResourceKind(String),
    #[error("invalid resource requirement: {0}")]
    InvalidResource(String),
    #[error("resource conflict: {0}")]
    ResourceConflict(String),
    #[error("resource lease is no longer valid for {0}")]
    LeaseInvalid(String),
    #[error("adapter failure: {0}")]
    Adapter(String),
    #[error("adapter crashed: {0}")]
    AdapterCrashed(String),
    #[error("adapter timed out after {0} ms")]
    AdapterTimeout(u64),
    #[error("adapter blocked the operation: {0}")]
    Blocked(String),
    #[error("environment changed, reobserve before acting: {0}")]
    EnvironmentChanged(String),
    #[error("verification failed: {0}")]
    VerificationFailed(String),
    #[error("reconcile required for {0}")]
    ReconcileRequired(String),
    #[error("operation not found: {0}")]
    OperationNotFound(String),
    #[error("stale generation: {0}")]
    StaleGeneration(String),
    #[error("store error: {0}")]
    Store(String),
}

/// The single gate. Holds the resource arbiter and the operation store.
pub struct ExecutionGate {
    store: Box<dyn GateStore + Send>,
    arbiter: ResourceArbiter,
}

impl Default for ExecutionGate {
    fn default() -> Self {
        Self::new()
    }
}

impl ExecutionGate {
    pub fn new() -> Self {
        Self {
            store: Box::new(MemoryGateStore::new()),
            arbiter: ResourceArbiter::new(),
        }
    }

    pub fn with_store(store: Box<dyn GateStore + Send>) -> Self {
        Self {
            store,
            arbiter: ResourceArbiter::new(),
        }
    }

    pub fn store(&self) -> &dyn GateStore {
        self.store.as_ref()
    }

    pub fn arbiter(&self) -> &ResourceArbiter {
        &self.arbiter
    }

    /// All receipts recorded so far.
    pub fn receipts(&self) -> Result<Vec<Receipt>, StoreError> {
        self.store.receipts()
    }

    /// Release every lease held by a retained (long-running) operation.
    pub fn release(&mut self, operation_id: &str) -> Result<(), GateError> {
        let record = self
            .store
            .operation(operation_id)
            .map_err(map_store_error)?
            .ok_or_else(|| GateError::OperationNotFound(operation_id.to_string()))?;
        for lease_id in &record.lease_ids {
            self.arbiter.release(lease_id);
        }
        self.store
            .update_phase(operation_id, GatePhase::Invalidated)
            .map_err(|error| GateError::Store(error.to_string()))
    }

    /// Run the full pipeline for one operation.
    pub fn execute(
        &mut self,
        request: &GateRequest,
        context: &GateContext,
        adapter: &mut dyn IntegrationAdapter,
    ) -> Result<GateOutcome, GateError> {
        let mut phases = vec![GatePhase::Received];

        // Idempotent replay: a settled operation is never re-invoked. Any
        // recorded receipt (success, failure or outcome-unknown) answers a
        // replay; an unknown outcome is resolved by reconciliation, never by
        // running the effect again.
        if let Some(existing) = self
            .store
            .receipt(&request.operation_id)
            .map_err(map_store_error)?
        {
            return Ok(GateOutcome {
                receipt: existing,
                output: serde_json::Value::Null,
                phases: vec![GatePhase::Receipted, GatePhase::Invalidated],
                lease_ids: Vec::new(),
                retained_leases: false,
                deduplicated: true,
            });
        }

        // 1. validate.
        request.tool.validate()?;
        request.tool.validate_arguments(&request.arguments)?;
        phases.push(GatePhase::Validated);

        // 2. persist.
        let resources = self.resolve_identities(&request.tool, &request.arguments)?;
        self.store
            .put_operation(OperationRecord {
                operation_id: request.operation_id.clone(),
                attempt_id: request.attempt_id.clone(),
                tool: request.tool.name.clone(),
                tool_version: request.tool.version,
                integration_id: request.integration_id.clone(),
                holder: context.holder.clone(),
                generation: context.generation.max(1),
                arguments: request.arguments.clone(),
                phase: GatePhase::Persisted,
                resources: resources.iter().map(|(_, key)| key.as_string()).collect(),
                lease_ids: Vec::new(),
                started_at_ms: context.now_ms,
                updated_at_ms: context.now_ms,
            })
            .map_err(map_store_error)?;
        phases.push(GatePhase::Persisted);
        phases.push(GatePhase::IdentityResolved);

        // 3. authorize.
        let mut authorized: Vec<AuthorizedResource> = Vec::new();
        for requirement in &request.tool.resources {
            let kind = match resource_kind(&requirement.kind) {
                Some(kind) => kind,
                None => return Err(GateError::UnknownResourceKind(requirement.kind.clone())),
            };
            let name = resolve_resource_name(requirement, &request.arguments)?;
            let key = match canonicalize(kind, &name) {
                Ok(key) => key,
                Err(error) => return Err(map_resource_error(error)),
            };
            let canonical = key.as_string();
            let scope = match requirement.scope {
                wind_integration_sdk::ResourceScope::Shared => GrantScope::Shared,
                wind_integration_sdk::ResourceScope::Exclusive => GrantScope::Exclusive,
            };
            let decision = check_grant(
                &context.grants,
                &GrantRequirement {
                    resource: canonical.clone(),
                    scope,
                },
                context.now_ms,
            );
            match decision {
                GrantDecision::Allowed { grant_id } => authorized.push(AuthorizedResource {
                    grant_id,
                    key,
                    canonical,
                    scope,
                    lease_grant: None,
                }),
                GrantDecision::Denied { reason } => {
                    if !requirement.optional {
                        let receipt = failure_receipt(
                            request,
                            &adapter_version(adapter),
                            context.now_ms,
                            ReceiptStatus::Denied,
                            EffectStatus::NoEffect,
                            format!("permission denied for {canonical}: {reason}"),
                        );
                        return self.abort(
                            request,
                            &mut phases,
                            receipt,
                            &[],
                            false,
                            GateError::PermissionDenied {
                                resource: canonical,
                                reason,
                            },
                        );
                    }
                }
            }
        }
        phases.push(GatePhase::Authorized);

        // 4. lease.
        let lease_requests: Vec<LeaseRequest> = authorized
            .iter()
            .map(|resource| LeaseRequest {
                key: resource.key.clone(),
                scope: match resource.scope {
                    GrantScope::Shared => LeaseScope::Shared,
                    GrantScope::Exclusive => LeaseScope::Exclusive,
                },
            })
            .collect();
        let lease_grants = match self.arbiter.acquire(
            &context.holder,
            lease_requests,
            context.now_ms,
            context.ttl_ms.max(1),
            context.deadline_ms,
        ) {
            Ok(grants) => grants,
            Err(conflict) => {
                let receipt = failure_receipt(
                    request,
                    &adapter_version(adapter),
                    context.now_ms,
                    ReceiptStatus::Denied,
                    EffectStatus::NoEffect,
                    format!("resource conflict: {conflict}"),
                );
                return self.abort(
                    request,
                    &mut phases,
                    receipt,
                    &[],
                    false,
                    GateError::ResourceConflict(conflict.to_string()),
                );
            }
        };
        for resource in authorized.iter_mut() {
            if let Some(grant) = lease_grants.iter().find(|grant| grant.key == resource.key) {
                resource.lease_grant = Some(grant.clone());
            }
        }
        let leases: Vec<LeaseGrant> = authorized
            .iter()
            .filter_map(|resource| resource.lease_grant.clone())
            .collect();
        self.store
            .update_phase(&request.operation_id, GatePhase::Leased)
            .map_err(map_store_error)?;
        let record = self
            .store
            .operation(&request.operation_id)
            .map_err(map_store_error)?
            .ok_or_else(|| GateError::OperationNotFound(request.operation_id.clone()))?;
        let mut updated = record;
        updated.lease_ids = leases.iter().map(|grant| grant.lease_id.clone()).collect();
        updated.updated_at_ms = context.now_ms;
        self.store.put_operation(updated).map_err(map_store_error)?;
        phases.push(GatePhase::Leased);

        // 5. revalidate grant + lease immediately before the effect.
        for resource in &authorized {
            let Some(lease) = &resource.lease_grant else {
                continue;
            };
            let lease_active = self.arbiter.revalidate(lease.fencing_token);
            let authorization = EffectAuthorization {
                grant_id: resource.grant_id.clone(),
                resource: resource.canonical.clone(),
                lease_id: Some(lease.lease_id.clone()),
                fencing_token: Some(lease.fencing_token),
            };
            match revalidate_grant(
                &context.grants,
                &authorization,
                context.now_ms,
                lease_active,
            ) {
                Revalidation::Valid => {}
                other => {
                    let reason = format!("{other:?}");
                    let receipt = failure_receipt(
                        request,
                        &adapter_version(adapter),
                        context.now_ms,
                        ReceiptStatus::Denied,
                        EffectStatus::NoEffect,
                        format!("lease revalidation failed: {reason}"),
                    );
                    return self.abort(
                        request,
                        &mut phases,
                        receipt,
                        &leases,
                        false,
                        GateError::LeaseInvalid(resource.canonical.clone()),
                    );
                }
            }
        }
        phases.push(GatePhase::Revalidated);
        phases.push(GatePhase::Prepared);
        self.store
            .update_phase(&request.operation_id, GatePhase::Dispatching)
            .map_err(map_store_error)?;
        phases.push(GatePhase::Dispatching);

        // 6. invoke.
        let call = AdapterCall {
            operation_id: request.operation_id.clone(),
            attempt_id: request.attempt_id.clone(),
            tool: request.tool.name.clone(),
            tool_version: request.tool.version,
            arguments: request.arguments.clone(),
        };
        let outcome = match adapter.invoke(&call) {
            Ok(outcome) => outcome,
            Err(error) => {
                let (status, effect) = adapter_failure_effect(&request.tool, &error);
                let receipt = failure_receipt(
                    request,
                    &adapter_version(adapter),
                    context.now_ms,
                    status,
                    effect,
                    error.to_string(),
                );
                let keep = plan_replay(
                    request.tool.effect_class,
                    0,
                    MAX_ATTEMPTS,
                    request.tool.idempotency_key(&request.arguments).is_some(),
                    request.tool.compensation.is_some(),
                )
                .keep_occupancy;
                return self.abort(
                    request,
                    &mut phases,
                    receipt,
                    &leases,
                    keep,
                    map_adapter_error(&error),
                );
            }
        };
        phases.push(GatePhase::Invoked);

        // 7. receipt + verify + reconcile.
        let adapter_version = adapter_version(adapter);
        let mut output = serde_json::Value::Null;
        let mut receipt = match &outcome {
            AdapterOutcome::Completed { observation } => {
                output = observation.payload.clone();
                let effect_status = if request.tool.effect_class == EffectClass::ReadOnly {
                    EffectStatus::NoEffect
                } else {
                    EffectStatus::Committed
                };
                success_receipt(
                    request,
                    &adapter_version,
                    observation.clone(),
                    effect_status,
                )
            }
            AdapterOutcome::NoEffect { observed_at } => success_receipt(
                request,
                &adapter_version,
                AdapterObservation::new(*observed_at),
                EffectStatus::NoEffect,
            ),
            AdapterOutcome::Reconcile {
                external_operation_id,
                reason,
            } => {
                // Response lost: record the external id, then reconcile without
                // re-invoking the effect.
                let mut receipt = failure_receipt(
                    request,
                    &adapter_version,
                    context.now_ms,
                    ReceiptStatus::ReconcileRequired,
                    EffectStatus::Unknown,
                    format!("response lost: {reason}"),
                );
                receipt.external_operation_id = Some(external_operation_id.clone());
                match adapter.reconcile(external_operation_id) {
                    Ok(AdapterOutcome::Completed { observation }) => {
                        output = observation.payload.clone();
                        let mut reconciled = success_receipt(
                            request,
                            &adapter_version,
                            observation,
                            EffectStatus::Committed,
                        );
                        reconciled.external_operation_id = Some(external_operation_id.clone());
                        reconciled.revisions.push("reconciled".to_string());
                        reconciled
                    }
                    _ => receipt,
                }
            }
            AdapterOutcome::Reobserve { reason, .. } => {
                let receipt = failure_receipt(
                    request,
                    &adapter_version,
                    context.now_ms,
                    ReceiptStatus::Failed,
                    EffectStatus::NoEffect,
                    format!("environment changed: {reason}"),
                );
                return self.abort(
                    request,
                    &mut phases,
                    receipt,
                    &leases,
                    false,
                    GateError::EnvironmentChanged(reason.clone()),
                );
            }
            AdapterOutcome::Blocked { reason } => {
                let receipt = failure_receipt(
                    request,
                    &adapter_version,
                    context.now_ms,
                    ReceiptStatus::Denied,
                    EffectStatus::NoEffect,
                    format!("blocked: {reason}"),
                );
                return self.abort(
                    request,
                    &mut phases,
                    receipt,
                    &leases,
                    false,
                    GateError::Blocked(reason.clone()),
                );
            }
        };

        let verification = match &outcome {
            AdapterOutcome::Completed { observation } => adapter.verify(
                &request.tool.verification,
                &AdapterOutcome::Completed {
                    observation: observation.clone(),
                },
            ),
            other => adapter.verify(&request.tool.verification, other),
        };
        match verification {
            wind_integration_sdk::VerificationResult::Satisfied => {}
            wind_integration_sdk::VerificationResult::Unverifiable { reason } => {
                if request.tool.effect_class.mutates() {
                    receipt.status = ReceiptStatus::OutcomeUnknown;
                    receipt.effect_status = EffectStatus::Unknown;
                    receipt.diagnostics =
                        SafeDiagnostics::new(format!("unverifiable: {reason}")).redacted();
                }
            }
            wind_integration_sdk::VerificationResult::Failed { reason } => {
                receipt.status = ReceiptStatus::Failed;
                let receipt = failure_receipt(
                    request,
                    &adapter_version,
                    context.now_ms,
                    ReceiptStatus::Failed,
                    receipt.effect_status,
                    format!("verification failed: {reason}"),
                );
                return self.abort(
                    request,
                    &mut phases,
                    receipt,
                    &leases,
                    false,
                    GateError::VerificationFailed(reason),
                );
            }
        }

        // P03 crash window: the effect (and the plugin's own artifact evidence)
        // is durable, the receipt is not. A restart must reconcile, never
        // replay blindly. The fault fires before the VERIFIED phase so the
        // operation stays a reconciliation candidate.
        crate::fault::crash_if(crate::fault::IntegrationFaultPoint::AfterEffectBeforeReceipt);
        self.store
            .update_phase(&request.operation_id, GatePhase::Verified)
            .map_err(map_store_error)?;
        self.store
            .put_receipt(receipt.clone())
            .map_err(map_store_error)?;
        phases.push(GatePhase::Receipted);
        phases.push(GatePhase::Verified);
        phases.push(GatePhase::EvidenceRecorded);

        // 8. invalidate (release) unless the effect class keeps occupancy.
        let keep = plan_replay(
            request.tool.effect_class,
            0,
            MAX_ATTEMPTS,
            request.tool.idempotency_key(&request.arguments).is_some(),
            request.tool.compensation.is_some(),
        )
        .keep_occupancy;
        let mut retained = false;
        if keep {
            retained = !leases.is_empty();
        } else {
            for lease in &leases {
                self.arbiter.release(&lease.lease_id);
            }
            self.store
                .update_phase(&request.operation_id, GatePhase::Invalidated)
                .map_err(map_store_error)?;
            phases.push(GatePhase::Invalidated);
        }

        Ok(GateOutcome {
            receipt,
            output,
            phases,
            lease_ids: leases.iter().map(|lease| lease.lease_id.clone()).collect(),
            retained_leases: retained,
            deduplicated: false,
        })
    }

    fn resolve_identities(
        &self,
        tool: &ToolDefinition,
        arguments: &serde_json::Value,
    ) -> Result<Vec<(String, wind_workspace::resources::identity::ResourceKey)>, GateError> {
        let mut resolved = Vec::new();
        for requirement in &tool.resources {
            let kind = resource_kind(&requirement.kind)
                .ok_or_else(|| GateError::UnknownResourceKind(requirement.kind.clone()))?;
            let name = resolve_resource_name(requirement, arguments)?;
            let key = canonicalize(kind, &name).map_err(map_resource_error)?;
            resolved.push((key.as_string(), key));
        }
        Ok(resolved)
    }

    #[allow(clippy::too_many_arguments)]
    fn abort(
        &mut self,
        request: &GateRequest,
        phases: &mut Vec<GatePhase>,
        receipt: Receipt,
        leases: &[LeaseGrant],
        keep_occupancy: bool,
        error: GateError,
    ) -> Result<GateOutcome, GateError> {
        let reconcile = receipt.needs_reconcile();
        self.store.put_receipt(receipt).map_err(map_store_error)?;
        phases.push(GatePhase::Receipted);
        phases.push(GatePhase::EvidenceRecorded);
        if !keep_occupancy {
            for lease in leases {
                self.arbiter.release(&lease.lease_id);
            }
        }
        // An outcome-unknown receipt stays a reconciliation candidate: the
        // operation phase is left at INVOKED so startup reconcile can inspect
        // the external state before anything is retried.
        let phase = if reconcile {
            GatePhase::Invoked
        } else {
            GatePhase::Failed
        };
        self.store
            .update_phase(&request.operation_id, phase)
            .map_err(map_store_error)?;
        phases.push(phase);
        phases.push(GatePhase::Invalidated);
        Err(error)
    }

    /// Persist the outcome of reconciling an interrupted operation. The gate
    /// never re-invokes here: the caller (composition root) resolved the
    /// external state through the adapter's `reconcile_crash`.
    pub fn settle_reconciled(
        &mut self,
        operation_id: &str,
        receipt: Receipt,
    ) -> Result<(), GateError> {
        self.store
            .operation(operation_id)
            .map_err(map_store_error)?
            .ok_or_else(|| GateError::OperationNotFound(operation_id.to_string()))?;
        self.store.put_receipt(receipt).map_err(map_store_error)?;
        self.store
            .update_phase(operation_id, GatePhase::Verified)
            .map_err(map_store_error)?;
        self.store
            .update_phase(operation_id, GatePhase::Invalidated)
            .map_err(map_store_error)?;
        Ok(())
    }
}

struct AuthorizedResource {
    grant_id: String,
    key: wind_workspace::resources::identity::ResourceKey,
    canonical: String,
    scope: GrantScope,
    lease_grant: Option<LeaseGrant>,
}

/// Map a tool's declared resource kind onto the canonical [`ResourceKind`].
///
/// A tool declares the kind as a string so an adapter can be written without
/// linking this crate; this is the one place that string becomes an identity,
/// and both the grant check and the lease arbiter are built from the result, so
/// a kind that is missing here can never be granted *or* leased.
fn resource_kind(kind: &str) -> Option<ResourceKind> {
    match kind {
        "editor" => Some(ResourceKind::Editor),
        "project" => Some(ResourceKind::Project),
        "file" => Some(ResourceKind::File),
        "binary_asset" | "blend_file" | "asset_file" => Some(ResourceKind::BinaryAsset),
        "desktop" => Some(ResourceKind::Desktop),
        "browser_context" => Some(ResourceKind::BrowserContext),
        "browser_tab" => Some(ResourceKind::BrowserTab),
        "gpu" => Some(ResourceKind::Gpu),
        "encoder" => Some(ResourceKind::Encoder),
        "disk" => Some(ResourceKind::Disk),
        "screen" => Some(ResourceKind::Screen),
        "audio" => Some(ResourceKind::Audio),
        "recording" => Some(ResourceKind::Recording),
        _ => None,
    }
}

/// Resolve one resource requirement against the call arguments. `{{field}}`
/// reads a string argument (the real `.blend`, project or profile); any other
/// name is used literally. This keeps the lease/grant identity equal to the
/// resource the effect actually touches.
pub fn resolve_resource_name(
    requirement: &wind_integration_sdk::ResourceRequirement,
    arguments: &serde_json::Value,
) -> Result<String, GateError> {
    let name = requirement.name.trim();
    if let Some(field) = name
        .strip_prefix("{{")
        .and_then(|rest| rest.strip_suffix("}}"))
    {
        let field = field.trim();
        return arguments
            .get(field)
            .and_then(|value| value.as_str())
            .filter(|value| !value.trim().is_empty())
            .map(str::to_string)
            .ok_or_else(|| {
                GateError::InvalidResource(format!(
                    "resource template {name} requires a non-empty string argument {field:?}"
                ))
            });
    }
    Ok(requirement.name.clone())
}

/// The canonical `kind:value` identity shared by the grant check and the lease
/// arbiter. The composition root uses the same function to build grants, so a
/// granted resource can never drift from the leased one.
pub fn canonical_resource(kind: &str, raw_name: &str) -> Result<String, GateError> {
    let kind =
        resource_kind(kind).ok_or_else(|| GateError::UnknownResourceKind(kind.to_string()))?;
    canonicalize(kind, raw_name)
        .map(|key| key.as_string())
        .map_err(map_resource_error)
}

fn map_resource_error(error: ResourceError) -> GateError {
    GateError::Adapter(error.to_string())
}

fn map_store_error(error: crate::store::StoreError) -> GateError {
    match error {
        crate::store::StoreError::GenerationConflict { .. } => {
            GateError::StaleGeneration(error.to_string())
        }
        other => GateError::Store(other.to_string()),
    }
}

fn map_adapter_error(error: &AdapterError) -> GateError {
    match error {
        AdapterError::Crashed(reason) => GateError::AdapterCrashed(reason.clone()),
        AdapterError::Timeout { ms } => GateError::AdapterTimeout(*ms),
        AdapterError::Unsupported(reason) => GateError::Adapter(reason.clone()),
        AdapterError::Invalid(reason) => GateError::Adapter(reason.clone()),
        AdapterError::Protocol(reason) => GateError::Adapter(reason.clone()),
    }
}

fn adapter_failure_effect(
    tool: &ToolDefinition,
    error: &AdapterError,
) -> (ReceiptStatus, EffectStatus) {
    if tool.effect_class.mutates() {
        match error {
            // Rejected before the adapter could run: no effect is possible.
            AdapterError::Unsupported(_) | AdapterError::Invalid(_) => {
                (ReceiptStatus::Failed, EffectStatus::NoEffect)
            }
            // A mutating operation that crashed, timed out or broke protocol
            // may already have had an effect; never claim otherwise.
            AdapterError::Crashed(_) | AdapterError::Timeout { .. } | AdapterError::Protocol(_) => {
                (ReceiptStatus::OutcomeUnknown, EffectStatus::Unknown)
            }
        }
    } else {
        (ReceiptStatus::Failed, EffectStatus::NoEffect)
    }
}

fn adapter_version(adapter: &dyn IntegrationAdapter) -> String {
    adapter.handshake().integration_version.clone()
}

fn now_ts(now_ms: u64) -> Timestamp {
    Timestamp::from_unix_seconds((now_ms / 1_000) as i64).unwrap_or_else(Timestamp::now_utc)
}

fn success_receipt(
    request: &GateRequest,
    adapter_version: &str,
    observation: AdapterObservation,
    effect_status: EffectStatus,
) -> Receipt {
    Receipt {
        operation_id: request.operation_id.clone(),
        attempt_id: request.attempt_id.clone(),
        adapter_version: adapter_version.to_string(),
        external_operation_id: observation.external_operation_id.clone(),
        revisions: observation.revisions.clone(),
        effect_status,
        artifacts: observation.artifacts.clone(),
        observed_at: observation.observed_at,
        status: ReceiptStatus::Succeeded,
        diagnostics: SafeDiagnostics::new("operation verified"),
    }
}

fn failure_receipt(
    request: &GateRequest,
    adapter_version: &str,
    now_ms: u64,
    status: ReceiptStatus,
    effect_status: EffectStatus,
    summary: impl Into<String>,
) -> Receipt {
    Receipt {
        operation_id: request.operation_id.clone(),
        attempt_id: request.attempt_id.clone(),
        adapter_version: adapter_version.to_string(),
        external_operation_id: None,
        revisions: Vec::new(),
        effect_status,
        artifacts: Vec::new(),
        observed_at: now_ts(now_ms),
        status,
        diagnostics: SafeDiagnostics::new(summary).redacted(),
    }
}

/// Receipt for an interrupted operation whose effect was proven present by the
/// adapter's crash reconciliation (startup reconcile).
pub fn reconciled_receipt(
    record: &OperationRecord,
    adapter_version: &str,
    observation: AdapterObservation,
) -> Receipt {
    Receipt {
        operation_id: record.operation_id.clone(),
        attempt_id: record.attempt_id.clone(),
        adapter_version: adapter_version.to_string(),
        external_operation_id: observation.external_operation_id.clone(),
        revisions: {
            let mut revisions = observation.revisions.clone();
            revisions.insert(0, "reconciled".to_string());
            revisions
        },
        effect_status: EffectStatus::Committed,
        artifacts: observation.artifacts.clone(),
        observed_at: observation.observed_at,
        status: ReceiptStatus::Succeeded,
        diagnostics: SafeDiagnostics::new("effect reconciled from durable output").redacted(),
    }
}

/// Receipt for an interrupted operation whose effect state cannot be proven.
/// It stays `OUTCOME_UNKNOWN` and is surfaced as NEEDS_ATTENTION; it is never
/// turned into a success and the effect is never re-run automatically.
pub fn unknown_receipt(
    record: &OperationRecord,
    adapter_version: &str,
    reason: impl Into<String>,
) -> Receipt {
    Receipt {
        operation_id: record.operation_id.clone(),
        attempt_id: record.attempt_id.clone(),
        adapter_version: adapter_version.to_string(),
        external_operation_id: None,
        revisions: vec!["needs_attention".to_string()],
        effect_status: EffectStatus::Unknown,
        artifacts: Vec::new(),
        observed_at: now_ts(record.updated_at_ms.max(record.started_at_ms)),
        status: ReceiptStatus::OutcomeUnknown,
        diagnostics: SafeDiagnostics::new(reason).redacted(),
    }
}

#[cfg(test)]
#[path = "gate_tests.rs"]
mod tests;
