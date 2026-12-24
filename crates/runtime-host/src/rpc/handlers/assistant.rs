//! `assistant/*` RPC handlers for the Gemini 4 Live Virtual Assistant.

use std::sync::Arc;

use serde_json::Value;
use windagent_protocol::v3::RpcCode;
use windagent_protocol::v3::{
    ASSISTANT_CONFIRM_REPLY, ASSISTANT_LIST_SOURCES, ASSISTANT_RUN_TASK, ASSISTANT_SEND_AUDIO,
    ASSISTANT_SEND_TEXT, ASSISTANT_SET_CAPTURE, ASSISTANT_SET_CONFIG, ASSISTANT_SET_CONTEXT,
    ASSISTANT_SET_MODE, ASSISTANT_START, ASSISTANT_STATUS, ASSISTANT_STOP, ASSISTANT_STOP_TASK,
    ASSISTANT_TRANSCRIBE, AssistantConfirmReplyParams, AssistantConfirmReplyResult,
    AssistantListSourcesParams, AssistantRunTaskParams, AssistantSendAudioParams,
    AssistantSendAudioResult, AssistantSendTextParams, AssistantSendTextResult,
    AssistantSetCaptureParams, AssistantSetCaptureResult, AssistantSetConfigParams,
    AssistantSetContextParams, AssistantSetContextResult, AssistantSetModeParams,
    AssistantSetModeResult, AssistantStartParams, AssistantState, AssistantStatusParams,
    AssistantStopParams, AssistantStopResult, AssistantStopTaskParams, AssistantStopTaskResult,
    AssistantTranscribeParams, AssistantTranscribeResult, ErrorCode, RpcError,
};

use super::{HandlerResult, HostContext, parse, to_value};
use crate::rpc::Router;

pub(crate) fn register(router: &mut Router) {
    router.register(ASSISTANT_STATUS, "assistant", |ctx, params| {
        Box::pin(status(ctx, params))
    });
    router.register(ASSISTANT_LIST_SOURCES, "assistant", |ctx, params| {
        Box::pin(list_sources(ctx, params))
    });
    router.register_detailed(ASSISTANT_START, "assistant", |ctx, params| {
        Box::pin(start(ctx, params))
    });
    router.register(ASSISTANT_STOP, "assistant", |ctx, params| {
        Box::pin(stop(ctx, params))
    });
    router.register_detailed(ASSISTANT_SEND_AUDIO, "assistant", |ctx, params| {
        Box::pin(send_audio(ctx, params))
    });
    router.register_detailed(ASSISTANT_SEND_TEXT, "assistant", |ctx, params| {
        Box::pin(send_text(ctx, params))
    });
    router.register_detailed(ASSISTANT_SET_CAPTURE, "assistant", |ctx, params| {
        Box::pin(set_capture(ctx, params))
    });
    router.register(ASSISTANT_SET_CONTEXT, "assistant", |ctx, params| {
        Box::pin(set_context(ctx, params))
    });
    router.register(ASSISTANT_SET_MODE, "assistant", |ctx, params| {
        Box::pin(set_mode(ctx, params))
    });
    router.register_detailed(ASSISTANT_RUN_TASK, "assistant", |ctx, params| {
        Box::pin(run_task(ctx, params))
    });
    router.register(ASSISTANT_STOP_TASK, "assistant", |ctx, params| {
        Box::pin(stop_task(ctx, params))
    });
    router.register(ASSISTANT_CONFIRM_REPLY, "assistant", |ctx, params| {
        Box::pin(confirm_reply(ctx, params))
    });
    router.register_detailed(ASSISTANT_TRANSCRIBE, "assistant", |ctx, params| {
        Box::pin(transcribe(ctx, params))
    });
    router.register(ASSISTANT_SET_CONFIG, "assistant", |ctx, params| {
        Box::pin(set_config(ctx, params))
    });
}

fn detailed_error(code: ErrorCode, message: String) -> RpcError {
    RpcError {
        code: code.rpc_code(),
        message,
        data: code,
    }
}

async fn status(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: AssistantStatusParams = parse(params)?;
    let state = ctx.state();
    to_value(state.assistant.status(state))
}

async fn list_sources(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: AssistantListSourcesParams = parse(params)?;
    to_value(crate::assistant::AssistantService::list_sources().await)
}

async fn start(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: AssistantStartParams = parse(params).map_err(RpcError::from_code)?;
    let state = Arc::clone(ctx.state());
    let result = state
        .assistant
        .start(Arc::clone(&state), params)
        .await
        .map_err(|msg| {
            let code = if msg.contains("API key") {
                ErrorCode::ProviderAuth
            } else {
                ErrorCode::Internal
            };
            detailed_error(code, msg)
        })?;
    to_value(result).map_err(RpcError::from_code)
}

async fn stop(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: AssistantStopParams = parse(params)?;
    let state = ctx.state();
    state.assistant.stop(Some(state)).await;
    to_value(AssistantStopResult {
        state: AssistantState::Idle,
    })
}

async fn send_audio(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: AssistantSendAudioParams = parse(params).map_err(RpcError::from_code)?;
    ctx.state()
        .assistant
        .send_audio(params.pcm16k_base64)
        .await
        .map_err(|msg| detailed_error(ErrorCode::Internal, msg))?;
    to_value(AssistantSendAudioResult {}).map_err(RpcError::from_code)
}

async fn send_text(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: AssistantSendTextParams = parse(params).map_err(RpcError::from_code)?;
    ctx.state()
        .assistant
        .send_text(params.text)
        .await
        .map_err(|msg| detailed_error(ErrorCode::Internal, msg))?;
    to_value(AssistantSendTextResult {}).map_err(RpcError::from_code)
}

async fn set_capture(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: AssistantSetCaptureParams = parse(params).map_err(RpcError::from_code)?;
    let state = ctx.state();
    let (capture_mode, capture_target_id, capture_target_title) = state
        .assistant
        .set_capture(state, params.mode, params.target_id)
        .await
        .map_err(|msg| detailed_error(ErrorCode::Internal, msg))?;
    to_value(AssistantSetCaptureResult {
        capture_mode,
        capture_target_id,
        capture_target_title,
    })
    .map_err(RpcError::from_code)
}

async fn set_context(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: AssistantSetContextParams = parse(params)?;
    ctx.state()
        .assistant
        .set_context(params.workspace_id, params.session_id);
    to_value(AssistantSetContextResult {})
}

async fn set_mode(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: AssistantSetModeParams = parse(params)?;
    let state = ctx.state();
    let mode = state.assistant.set_mode(state, params.mode).await;
    to_value(AssistantSetModeResult { mode })
}

async fn run_task(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: AssistantRunTaskParams = parse(params).map_err(RpcError::from_code)?;
    let state = ctx.state();
    let result = state
        .assistant
        .run_task(Arc::clone(state), params)
        .await
        .map_err(|msg| detailed_error(ErrorCode::Internal, msg))?;
    to_value(result).map_err(RpcError::from_code)
}

async fn stop_task(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: AssistantStopTaskParams = parse(params)?;
    let state = ctx.state();
    let planner_state = state.assistant.stop_task(Some(state)).await;
    to_value(AssistantStopTaskResult {
        state: planner_state,
    })
}

async fn confirm_reply(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: AssistantConfirmReplyParams = parse(params)?;
    let state = ctx.state();
    if !state
        .assistant
        .confirm_reply(&params.confirm_id, params.approved)
    {
        return Err(ErrorCode::NotFound);
    }
    to_value(AssistantConfirmReplyResult {})
}

async fn transcribe(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: AssistantTranscribeParams = parse(params).map_err(RpcError::from_code)?;
    let state = ctx.state();
    let text = state
        .assistant
        .transcribe(state, params.pcm16k_base64)
        .await
        .map_err(|msg| detailed_error(ErrorCode::Internal, msg))?;
    to_value(AssistantTranscribeResult { text }).map_err(RpcError::from_code)
}

async fn set_config(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: AssistantSetConfigParams = parse(params)?;
    let state = ctx.state();
    to_value(state.assistant.set_config(params))
}
