//! Host-side framed-RPC client for one plugin process (P03).
//!
//! Every request carries a schema version and a monotonic correlation id. The
//! reply is proven to answer *that* request (id/schema) before it is trusted.
//! The client enforces the per-call deadline and cancellation: either one
//! terminates the plugin process tree through [`PluginProcess`], so a hung
//! plugin can never hold the host.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use wind_integration_sdk::{
    decode_reply, encode_message, AdapterCall, AdapterOutcome, IntegrationHandshake, RpcError,
    RpcMessage, RpcReply, ToolDefinition, VerificationResult,
};

use crate::launcher::PluginProcess;
use crate::plugin::PluginError;
use crate::transport::{decode_frame, encode_frame, Frame, MAX_FRAME_BYTES};

/// One RPC conversation with a live plugin process.
#[derive(Debug)]
pub struct PluginRpcClient {
    process: PluginProcess,
    next_correlation: u64,
    call_timeout: Duration,
    cancel: Arc<AtomicBool>,
}

impl PluginRpcClient {
    pub fn new(process: PluginProcess, call_timeout: Duration) -> Self {
        Self {
            process,
            next_correlation: 0,
            call_timeout,
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn pid(&self) -> u32 {
        self.process.pid
    }

    pub fn launch_id(&self) -> u64 {
        self.process.launch_id
    }

    pub fn executable_digest(&self) -> &str {
        &self.process.executable_digest
    }

    /// Bounded, redacted plugin stderr for diagnostics.
    pub fn stderr_diagnostic(&self) -> String {
        self.process.stderr_diagnostic()
    }

    /// Shared cancellation flag: setting it stops the next/current call.
    pub fn cancel_handle(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancel)
    }

    pub fn is_alive(&mut self) -> bool {
        self.process.is_alive()
    }

    pub fn stop(&mut self) {
        let _ = self.process.stop();
    }

    /// Ask the plugin for its contract surface. Every tool definition is
    /// validated and the handshake is negotiated before anything is registered.
    pub fn describe(
        &mut self,
    ) -> Result<(IntegrationHandshake, Vec<ToolDefinition>), PluginError> {
        let reply = self.call(|correlation| RpcMessage::describe(correlation))?;
        match reply {
            RpcReply::Description {
                handshake, tools, ..
            } => {
                for tool in &tools {
                    tool.validate()
                        .map_err(|error| PluginError::Protocol(error.to_string()))?;
                }
                let issues = wind_integration_sdk::check_handshake(&handshake);
                if !issues.is_empty() {
                    return Err(PluginError::Protocol(format!(
                        "handshake conformance failed: {issues:?}"
                    )));
                }
                let advertised: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
                for operation in &handshake.supported_operations {
                    if !advertised.contains(&operation.as_str()) {
                        return Err(PluginError::Protocol(format!(
                            "handshake advertises {operation:?} without a tool definition"
                        )));
                    }
                }
                Ok((handshake, tools))
            }
            other => Err(unexpected("description", &other)),
        }
    }

    /// Invoke one tool call.
    pub fn invoke(
        &mut self,
        call: &AdapterCall,
    ) -> Result<(AdapterOutcome, VerificationResult), PluginError> {
        let reply = self.call(|correlation| RpcMessage::invoke(correlation, call.clone()))?;
        outcome_of(reply)
    }

    /// Reconcile an interrupted call without re-running the effect.
    pub fn reconcile(
        &mut self,
        call: &AdapterCall,
    ) -> Result<(AdapterOutcome, VerificationResult), PluginError> {
        let reply = self.call(|correlation| RpcMessage::reconcile(correlation, call.clone()))?;
        outcome_of(reply)
    }

    /// Health probe. Never mutates external state.
    pub fn health(&mut self) -> Result<(wind_integration_sdk::Health, String), PluginError> {
        let reply = self.call(|correlation| RpcMessage::health(correlation))?;
        match reply {
            RpcReply::Health { health, detail, .. } => Ok((health, detail)),
            other => Err(unexpected("health", &other)),
        }
    }

    /// Best-effort graceful shutdown; the process is always stopped afterwards.
    pub fn shutdown(&mut self) {
        let _ = self.call(|correlation| RpcMessage::shutdown(correlation));
        self.stop();
    }

    fn next_correlation(&mut self) -> u64 {
        self.next_correlation += 1;
        self.next_correlation
    }

    fn call(
        &mut self,
        build: impl FnOnce(u64) -> RpcMessage,
    ) -> Result<RpcReply, PluginError> {
        if self.cancel.load(Ordering::SeqCst) {
            return Err(PluginError::CallCancelled);
        }
        let request = build(self.next_correlation());
        let correlation = request.correlation_id();
        let payload =
            encode_message(&request).map_err(|error| PluginError::Protocol(error.to_string()))?;
        let encoded = encode_frame(&Frame::new(correlation, payload), MAX_FRAME_BYTES)
            .map_err(|error| PluginError::Protocol(error.to_string()))?;
        self.process.send_frame(&encoded)?;
        let bytes = self
            .process
            .recv_frame(self.call_timeout, &self.cancel)?;
        let frame = decode_frame(&bytes, MAX_FRAME_BYTES)
            .map_err(|error| PluginError::Protocol(error.to_string()))?;
        if frame.id != correlation {
            return Err(PluginError::Protocol(format!(
                "reply frame correlation {} does not match request {correlation}",
                frame.id
            )));
        }
        let reply = decode_reply(&frame.payload, &request)
            .map_err(|error| PluginError::Protocol(error.to_string()))?;
        Ok(reply)
    }
}

fn outcome_of(
    reply: RpcReply,
) -> Result<(AdapterOutcome, VerificationResult), PluginError> {
    match reply {
        RpcReply::Outcome {
            outcome,
            verification,
            ..
        } => Ok((outcome, verification)),
        RpcReply::Error { error, .. } => Err(map_plugin_error(&error)),
        other => Err(unexpected("outcome", &other)),
    }
}

/// Map a plugin-reported error into the launcher's typed error vocabulary.
/// The message is untrusted: it is bounded and redacted first.
pub fn map_plugin_error(error: &RpcError) -> PluginError {
    let message = wind_integration_sdk::safe_diagnostic(&error.message, 512);
    match error.code.as_str() {
        "INVALID" => PluginError::Protocol(format!("invalid call: {message}")),
        "UNSUPPORTED" => PluginError::Protocol(format!("unsupported: {message}")),
        "EFFECT_UNKNOWN" => PluginError::Protocol(format!("effect unknown: {message}")),
        _ => PluginError::Protocol(format!("{}: {message}", error.code)),
    }
}

fn unexpected(expected: &str, reply: &RpcReply) -> PluginError {
    PluginError::Protocol(format!("expected a {expected} reply, got {reply:?}"))
}
