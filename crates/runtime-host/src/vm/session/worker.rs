//! Phiên máy ảo dùng chung đóng vai worker điều phối: chờ lượt xong, trả lời
//! các việc guest nhờ, và đưa thay đổi về worktree của worker trên host.

use tokio::sync::watch;
use windagent_agent_api::guest_worker::{
    GuestHostCall, GuestHostOutcome, GuestHostReplyParams, GuestHostReplyResult, GuestHostRequest,
    GuestWorkerBindParams, GuestWorkerBindResult, METHOD_HOST_REPLY, METHOD_WORKER_BIND,
};
use windagent_agent_api::orchestration::OrchWorkerCaller;

use super::*;

/// Lượt kết thúc gần nhất, kèm lỗi mà bản ghi lượt không giữ.
pub(super) type LastTurn = watch::Sender<Option<TurnOutcome>>;

impl VmSessionProxy {
    /// Gắn nhiệm vụ cho tiến trình guest vừa khởi động.
    pub async fn bind_worker(&self, params: &GuestWorkerBindParams) -> Result<(), String> {
        let client = self.active_rpc().await?;
        let _bound: GuestWorkerBindResult = client
            .call(METHOD_WORKER_BIND, params, RPC_CALL_TIMEOUT)
            .await?;
        Ok(())
    }

    /// Chờ lượt kết thúc; máy ảo tắt giữa chừng cũng là kết thúc.
    pub async fn turn_ended(&self, turn_id: &TurnId) -> Result<TurnOutcome, String> {
        let mut last = self.last_turn.subscribe();
        last.wait_for(|end| end.as_ref().is_some_and(|end| end.turn_id == *turn_id))
            .await
            .map_err(|_| "internal: phiên máy ảo đã đóng".to_owned())?
            .clone()
            .ok_or_else(|| "internal: thiếu kết quả lượt".to_owned())
    }

    pub(super) fn turn_was_ended(&self, outcome: TurnOutcome) {
        self.last_turn.send_replace(Some(outcome));
    }

    /// Trả lời một việc guest nhờ. Chạy riêng: làm xong cần gọi lại vào guest,
    /// mà vòng đọc đang giao việc này không được chờ chính nó.
    pub(super) fn answer_host_call(self: &Arc<Self>, call: GuestHostCall) {
        let proxy = Arc::clone(self);
        tokio::spawn(async move {
            let call_id = call.call_id.clone();
            let outcome = match proxy.serve_worker(call).await {
                Ok(value) => GuestHostOutcome::Ok(value),
                Err(error) => GuestHostOutcome::Error(error),
            };
            let sent: Result<GuestHostReplyResult, String> = match proxy.active_rpc().await {
                Ok(client) => {
                    let reply = GuestHostReplyParams { call_id, outcome };
                    client
                        .call(METHOD_HOST_REPLY, &reply, RPC_CALL_TIMEOUT)
                        .await
                }
                Err(error) => Err(error),
            };
            if let Err(error) = sent {
                eprintln!(
                    "windagent-runtime-host: không trả lời được worker trong phiên {}: {error}",
                    proxy.session_id
                );
            }
        });
    }

    async fn serve_worker(&self, call: GuestHostCall) -> Result<Value, String> {
        let service = self
            .session
            .worker_orchestration_service()
            .map_err(|error| format!("internal: {error}"))?
            .ok_or_else(|| "policy_denied: phiên này không phải worker".to_owned())?;
        let caller = OrchWorkerCaller {
            session_id: self.session_id.clone(),
            turn_id: call.turn_id,
            tool_call_id: call.tool_call_id,
        };
        match call.request {
            GuestHostRequest::Ask(params) => {
                let asked = service.ask(caller, params_of(params)?).await?;
                self.session.mark_worker_waiting();
                value_of(&asked)
            }
            GuestHostRequest::Note(params) => {
                value_of(&service.note(caller, params_of(params)?).await?)
            }
            GuestHostRequest::Done(params) => {
                let mut params: windagent_agent_api::orchestration::OrchDoneParams =
                    params_of(params)?;
                // Báo xong là lúc worktree được gộp, nên thay đổi phải về trước.
                let left_behind = self
                    .bring_changes_back(Some(caller.turn_id.clone()))
                    .await?;
                if !left_behind.is_empty() {
                    params.summary.push_str(&format!(
                        "\n[không lấy được từ máy ảo: {}]",
                        left_behind.join(", ")
                    ));
                }
                let done = service.done(caller, params).await?;
                self.session.mark_worker_done_called();
                value_of(&done)
            }
        }
    }

    /// Chép thay đổi trong máy ảo về worktree của worker; trả các tệp không
    /// chép được.
    pub async fn bring_changes_back(&self, turn_id: Option<TurnId>) -> Result<Vec<String>, String> {
        let report = self.import_changes(turn_id).await?;
        Ok(report
            .conflicts
            .into_iter()
            .chain(report.rejected)
            .map(|(path, _)| path)
            .collect())
    }
}

fn params_of<T: serde::de::DeserializeOwned>(params: Value) -> Result<T, String> {
    serde_json::from_value(params).map_err(|error| format!("invalid_params: {error}"))
}

fn value_of(value: &impl Serialize) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|error| format!("internal: {error}"))
}
