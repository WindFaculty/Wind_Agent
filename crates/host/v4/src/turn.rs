//! `turn.*`: sending a message, stopping and steering the answer.

use windagent_api_v4::ns::turn::{
    TurnCancel, TurnCancelParams, TurnStart, TurnStartParams, TurnStartResult, TurnSteer,
    TurnSteerParams, TurnSteerResult,
};
use windagent_api_v4::value::Empty;
use windagent_rpc::Router;

use super::{Bridge, Result, convert, error, session};
use windagent_host_core::conversation;

pub fn register(router: &mut Router<Bridge>) {
    router.handle::<TurnStart, _, _>(|bridge, params| async move { start(&bridge, params).await });
    router
        .handle::<TurnCancel, _, _>(|bridge, params| async move { cancel(&bridge, params).await });
    router.handle::<TurnSteer, _, _>(|bridge, params| async move { steer(&bridge, params).await });
}

/// The server already runs a repeated command once, so every call is new.
fn request_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

async fn start(bridge: &Bridge, params: TurnStartParams) -> Result<TurnStartResult> {
    let session_id = params.session_id.0;
    let started = conversation::turn::start(
        &bridge.state,
        &session_id.as_str().into(),
        &request_id(),
        convert::domain_content(params.content)?,
        params.model_ref.map(convert::domain_model_ref),
    )
    .await
    .map_err(error::from_failure)?;
    let turn = session::turn(bridge, &session_id, started.as_str()).await?;
    Ok(TurnStartResult { turn })
}

async fn cancel(bridge: &Bridge, params: TurnCancelParams) -> Result<Empty> {
    session::cancelling(bridge, params.session_id.as_str(), params.turn_id.as_str()).await;
    conversation::turn::cancel(
        &bridge.state,
        &params.session_id.0.into(),
        &params.turn_id.0.into(),
    )
    .await
    .map_err(error::from_failure)?;
    Ok(Empty {})
}

async fn steer(bridge: &Bridge, params: TurnSteerParams) -> Result<TurnSteerResult> {
    let content = convert::domain_content(params.content)?;
    let accepted = steer_with(
        bridge,
        params.session_id.as_str(),
        params.turn_id.as_str(),
        content,
    )
    .await?;
    Ok(TurnSteerResult { accepted })
}

pub async fn steer_with(
    bridge: &Bridge,
    session_id: &str,
    turn_id: &str,
    content: Vec<windagent_session_api::ContentBlock>,
) -> Result<bool> {
    conversation::turn::steer(
        &bridge.state,
        &session_id.into(),
        &turn_id.into(),
        &request_id(),
        content,
    )
    .await
    .map_err(error::from_failure)
}
