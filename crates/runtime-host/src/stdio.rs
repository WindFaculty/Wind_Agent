//! The host over stdin and stdout. The first frame of the client tells which
//! protocol it speaks: v4, v3 or v2.

use std::io;
use std::sync::Arc;

use tokio::io::AsyncReadExt as _;
use windagent_api_v4::error::ApiError;
use windagent_api_v4::frame::{Request, Response};
use windagent_protocol::MAX_V2_FRAME_BYTES;
use windagent_rpc::{MAX_FRAME_BYTES, frame};

use crate::host::{HostRuntime, serve_async};
use crate::{rpc, v4};

pub async fn serve(runtime: Arc<HostRuntime>) -> io::Result<()> {
    let mut input = tokio::io::stdin();
    let first = windagent_protocol::v3::read_frame(&mut input, MAX_V2_FRAME_BYTES).await?;
    let Some(first) = first else {
        return Ok(());
    };
    if v4::is_first_frame(&first) {
        let host = v4::Host::start(runtime.ready_v3_state().await?)?;
        let served = host.serve(Some(first), input, tokio::io::stdout()).await;
        host.shutdown().await;
        return served;
    }

    // Re-attach the peeked frame so both serving paths see an untouched stream.
    let mut buffered = Vec::with_capacity(first.len() + 4);
    buffered.extend_from_slice(&(first.len() as u32).to_le_bytes());
    buffered.extend_from_slice(&first);
    let input = std::io::Cursor::new(buffered).chain(input);

    if is_v3_start(&first) {
        let state = runtime.ready_v3_state().await?;
        rpc::serve(input, tokio::io::stdout(), runtime, state).await
    } else {
        serve_async(input, tokio::io::stdout(), runtime).await
    }
}

/// Answers the first request of a v4 client with `error` instead of serving it,
/// so that the interface can say why there is no host.
pub async fn refuse(error: ApiError) -> io::Result<()> {
    let mut input = tokio::io::stdin();
    let Some(first) = frame::read(&mut input, MAX_FRAME_BYTES).await? else {
        return Ok(());
    };
    if v4::is_first_frame(&first)
        && let Ok(request) = serde_json::from_slice::<Request>(&first)
    {
        let body = serde_json::to_vec(&Response::new(request.id, Err(error)))?;
        frame::write(&mut tokio::io::stdout(), &body).await?;
    }
    Ok(())
}

/// v2 clients start with `handshake`; every other method belongs to v3. In
/// particular a v3 method sent before `initialize` must reach the v3 router so
/// it can answer with `capability_not_negotiated` instead of a v2 parse error.
fn is_v3_start(body: &[u8]) -> bool {
    let Ok(message) = serde_json::from_slice::<serde_json::Value>(body) else {
        return false;
    };
    let Some(method) = message.get("method").and_then(|value| value.as_str()) else {
        return false;
    };
    !matches!(
        method,
        "handshake"
            | "health"
            | "shutdown"
            | "start_task"
            | "cancel_task"
            | "submit_approval"
            | "get_task_snapshot"
            | "list_tasks"
    )
}
