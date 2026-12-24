//! Phiên guest đóng vai worker điều phối: bộ công cụ, trần chi phí và đường
//! gọi ngược về host cho `orch_ask`, `orch_note`, `orch_done`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use windagent_toolset::BuiltinTools as _;

use futures_util::future::BoxFuture;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::sync::oneshot;
use windagent_agent::session::permission::{BackgroundGuard, BackgroundOptions, BackgroundVerdict};
use windagent_agent::session::{ModelCallOptions, Session};
use windagent_agent_api::guest_worker::{
    GuestHostCall, GuestHostOutcome, GuestHostReplyParams, GuestHostRequest, GuestWorkerBindParams,
    NOTIFY_HOST_CALL,
};
use windagent_agent_api::orchestration::{
    OrchAskOutcome, OrchAskParams, OrchDoneParams, OrchNoteParams, OrchWorkerCaller,
    OrchWorkerDoneOutcome, OrchestrationWorkerContext, OrchestrationWorkerService,
};
use windagent_agent_api::tool::ToolRegistry;
use windagent_gateway::ReasoningEffort;
use windagent_orchestration_api::OrchTask;
use windagent_policy::{Action, Decision};
use windagent_toolset::worker_kind::WorkerKind;

use crate::transport::{RpcError, RpcWriter};

/// `orch_done` chờ host lấy thay đổi về và gộp vào workspace.
const HOST_REPLY_TIMEOUT: Duration = Duration::from_secs(600);

type Waiting = Mutex<HashMap<String, oneshot::Sender<GuestHostOutcome>>>;

/// Các lời nhờ đang chờ host trả lời.
pub struct HostCalls {
    writer: Arc<RpcWriter>,
    next: AtomicU64,
    waiting: Waiting,
}

/// Bỏ chỗ chờ khi lượt bị hủy giữa lúc chờ host.
struct Seat<'a> {
    waiting: &'a Waiting,
    call_id: String,
}

impl Drop for Seat<'_> {
    fn drop(&mut self) {
        self.waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.call_id);
    }
}

impl HostCalls {
    #[must_use]
    pub fn new(writer: Arc<RpcWriter>) -> Arc<Self> {
        Arc::new(Self {
            writer,
            next: AtomicU64::new(1),
            waiting: Mutex::default(),
        })
    }

    pub fn reply(&self, params: GuestHostReplyParams) {
        let waiter = self
            .waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&params.call_id);
        if let Some(waiter) = waiter {
            let _ = waiter.send(params.outcome);
        }
    }

    async fn call<T: DeserializeOwned>(
        &self,
        caller: OrchWorkerCaller,
        request: GuestHostRequest,
    ) -> Result<T, String> {
        let call_id = format!("host-{}", self.next.fetch_add(1, Ordering::Relaxed));
        let (tx, rx) = oneshot::channel();
        self.waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(call_id.clone(), tx);
        let seat = Seat {
            waiting: &self.waiting,
            call_id,
        };
        let call = GuestHostCall {
            call_id: seat.call_id.clone(),
            turn_id: caller.turn_id,
            tool_call_id: caller.tool_call_id,
            request,
        };
        self.writer
            .notify(NOTIFY_HOST_CALL, &call)
            .await
            .map_err(|error| format!("internal: không gửi được yêu cầu về host: {error}"))?;
        match tokio::time::timeout(HOST_REPLY_TIMEOUT, rx).await {
            Ok(Ok(GuestHostOutcome::Ok(value))) => serde_json::from_value(value)
                .map_err(|error| format!("internal: câu trả lời của host sai dạng: {error}")),
            Ok(Ok(GuestHostOutcome::Error(error))) => Err(error),
            Ok(Err(_)) | Err(_) => Err("timeout: host không trả lời".to_owned()),
        }
    }
}

fn payload(params: &impl Serialize) -> Result<Value, String> {
    serde_json::to_value(params).map_err(|error| format!("internal: {error}"))
}

impl OrchestrationWorkerService for HostCalls {
    fn ask<'a>(
        &'a self,
        caller: OrchWorkerCaller,
        params: OrchAskParams,
    ) -> BoxFuture<'a, Result<OrchAskOutcome, String>> {
        Box::pin(async move {
            self.call(caller, GuestHostRequest::Ask(payload(&params)?))
                .await
        })
    }

    fn note<'a>(
        &'a self,
        caller: OrchWorkerCaller,
        params: OrchNoteParams,
    ) -> BoxFuture<'a, Result<OrchTask, String>> {
        Box::pin(async move {
            self.call(caller, GuestHostRequest::Note(payload(&params)?))
                .await
        })
    }

    fn done<'a>(
        &'a self,
        caller: OrchWorkerCaller,
        params: OrchDoneParams,
    ) -> BoxFuture<'a, Result<OrchWorkerDoneOutcome, String>> {
        Box::pin(async move {
            self.call(caller, GuestHostRequest::Done(payload(&params)?))
                .await
        })
    }
}

/// Không có người ngồi duyệt trong máy ảo: máy ảo là ranh giới, chỉ giữ các
/// điều cấm.
struct Unattended;

impl BackgroundGuard for Unattended {
    fn on_decision<'a>(
        &'a self,
        _session: &'a Session,
        _action: &'a Action,
        decision: &'a Decision,
        _args: &'a Value,
        _tool: &'a str,
    ) -> BoxFuture<'a, BackgroundVerdict> {
        Box::pin(async move {
            match decision {
                Decision::Deny { reason } => BackgroundVerdict::Deny(reason.clone()),
                Decision::Allow | Decision::Ask { .. } => BackgroundVerdict::Allow,
            }
        })
    }
}

/// Biến phiên thành worker của một nhiệm vụ. Worker trong máy ảo không giao
/// việc tiếp cho worker khác.
pub fn bind(
    session: &Session,
    host: &Arc<HostCalls>,
    params: &GuestWorkerBindParams,
) -> Result<(), RpcError> {
    let kind = params
        .kind
        .as_deref()
        .map(WorkerKind::parse)
        .transpose()
        .map_err(RpcError::invalid_params)?;
    let failed = |error| RpcError::internal(format!("Không gắn được worker: {error}"));
    let mut tools = ToolRegistry::guest();
    tools.register_worker_orch_tools();
    // Worker chạy tiếp được gắn lại vào phiên đang sống, màn hình đã sẵn sàng.
    if session
        .tool_registry()
        .map_err(failed)?
        .get("gui_observe")
        .is_some()
    {
        tools.register_gui_tools();
    }
    if let Some(kind) = kind {
        kind.apply(&mut tools);
    }
    session
        .set_worker_context(OrchestrationWorkerContext {
            run_id: params.run_id.clone(),
            task_id: params.task_id.clone(),
            task_title: params.task_title.clone(),
            dispatch_id: params.dispatch_id.clone(),
            parent_dispatch_id: None,
            depth: params.depth,
            max_depth: params.depth,
            agent: "internal".to_owned(),
        })
        .map_err(failed)?;
    session
        .set_worker_orchestration_service(Arc::clone(host) as Arc<dyn OrchestrationWorkerService>)
        .map_err(failed)?;
    session.set_tools(tools).map_err(failed)?;
    session.set_model_call_options(ModelCallOptions {
        reasoning_effort: params.effort.as_deref().and_then(ReasoningEffort::parse),
        max_output_tokens: kind.map(|kind| kind.spec().max_output_tokens),
        ..ModelCallOptions::default()
    });
    session.set_stream_retry_attempts(params.stream_retries);
    session.set_background_options(BackgroundOptions {
        guard: Arc::new(Unattended),
        step_limit: usize::try_from(params.step_limit.get()).unwrap_or(usize::MAX),
        token_limit: params.token_limit.get(),
        usage: Arc::default(),
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use windagent_types::{SessionId, ToolCallId, TurnId};

    fn caller() -> OrchWorkerCaller {
        OrchWorkerCaller {
            session_id: SessionId::from("ses"),
            turn_id: TurnId::from("turn"),
            tool_call_id: ToolCallId::from("call"),
        }
    }

    fn ask() -> OrchAskParams {
        OrchAskParams {
            question: "Dùng thư viện nào?".to_owned(),
            options: None,
        }
    }

    async fn first_call(host: &HostCalls) -> String {
        loop {
            let waiting = host.waiting.lock().expect("waiting").keys().next().cloned();
            if let Some(call_id) = waiting {
                return call_id;
            }
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test]
    async fn cau_tra_loi_ve_dung_loi_nho() {
        let host = HostCalls::new(RpcWriter::new(tokio::io::sink()));
        let (asked, ()) = tokio::join!(host.ask(caller(), ask()), async {
            let call_id = first_call(&host).await;
            host.reply(GuestHostReplyParams {
                call_id: "host-khac".to_owned(),
                outcome: GuestHostOutcome::Error("không phải của ai".to_owned()),
            });
            host.reply(GuestHostReplyParams {
                call_id,
                outcome: GuestHostOutcome::Ok(json!({ "message_id": "msg_1" })),
            });
        });
        assert_eq!(asked.expect("ask").message_id.as_str(), "msg_1");

        let (refused, ()) = tokio::join!(host.ask(caller(), ask()), async {
            let call_id = first_call(&host).await;
            host.reply(GuestHostReplyParams {
                call_id,
                outcome: GuestHostOutcome::Error("lifecycle_conflict: đã xong".to_owned()),
            });
        });
        assert_eq!(refused.unwrap_err(), "lifecycle_conflict: đã xong");
    }

    #[tokio::test]
    async fn luot_bi_huy_thi_khong_con_cho() {
        let host = HostCalls::new(RpcWriter::new(tokio::io::sink()));
        let asked = host.ask(caller(), ask());
        assert!(
            tokio::time::timeout(Duration::from_millis(20), asked)
                .await
                .is_err()
        );
        assert!(host.waiting.lock().expect("waiting").is_empty());
    }
}
