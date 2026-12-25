//! The host over stdin and stdout.

use std::io;
use std::sync::Arc;

use windagent_api_v4::error::ApiError;
use windagent_api_v4::frame::{Request, Response};
use windagent_rpc::{MAX_FRAME_BYTES, frame};

use crate::state::HostState;
use crate::v4;

pub async fn serve(state: Arc<HostState>) -> io::Result<()> {
    let host = v4::Host::start(state)?;
    let served = host.serve(tokio::io::stdin(), tokio::io::stdout()).await;
    host.shutdown().await;
    served
}

/// Answers the first request of a client with `error` instead of serving it,
/// so that the interface can say why there is no host.
pub async fn refuse(error: ApiError) -> io::Result<()> {
    let mut input = tokio::io::stdin();
    let Some(first) = frame::read(&mut input, MAX_FRAME_BYTES).await? else {
        return Ok(());
    };
    if let Ok(request) = serde_json::from_slice::<Request>(&first) {
        let body = serde_json::to_vec(&Response::new(request.id, Err(error)))?;
        frame::write(&mut tokio::io::stdout(), &body).await?;
    }
    Ok(())
}
