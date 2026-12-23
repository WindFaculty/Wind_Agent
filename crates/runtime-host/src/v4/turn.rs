//! `turn.*`: sending a message, stopping and steering the answer.

use serde_json::{Value, json};
use windagent_api_v4::ns::turn::{
    TurnCancel, TurnCancelParams, TurnStart, TurnStartParams, TurnStartResult, TurnSteer,
    TurnSteerParams, TurnSteerResult,
};
use windagent_api_v4::value::Empty;
use windagent_protocol::v3;
use windagent_rpc::Router;

use super::{Bridge, Result, convert, session};

pub fn register(router: &mut Router<Bridge>) {
    router.handle::<TurnStart, _, _>(|bridge, params| async move { start(&bridge, params).await });
    router
        .handle::<TurnCancel, _, _>(|bridge, params| async move { cancel(&bridge, params).await });
    router.handle::<TurnSteer, _, _>(|bridge, params| async move { steer(&bridge, params).await });
}

/// The v4 server already runs a repeated command once, so v3 gets a new id
/// each time.
fn request_id() -> v3::ClientRequestId {
    uuid::Uuid::new_v4().to_string().into()
}

async fn start(bridge: &Bridge, params: TurnStartParams) -> Result<TurnStartResult> {
    let session_id = params.session_id.0;
    let started: v3::SessionPromptResult = bridge
        .v3(
            "session/prompt",
            &v3::SessionPromptParams {
                session_id: session_id.as_str().into(),
                client_request_id: request_id(),
                content: convert::v3_content(params.content)?,
                model_ref: params.model_ref.map(convert::v3_model_ref),
            },
        )
        .await?;
    let turn = session::turn(bridge, &session_id, started.turn_id.as_str()).await?;
    Ok(TurnStartResult { turn })
}

async fn cancel(bridge: &Bridge, params: TurnCancelParams) -> Result<Empty> {
    session::cancelling(bridge, params.session_id.as_str(), params.turn_id.as_str()).await;
    bridge.v3::<_, Value>("session/cancel", &params).await?;
    Ok(Empty {})
}

async fn steer(bridge: &Bridge, params: TurnSteerParams) -> Result<TurnSteerResult> {
    let content = convert::v3_content(params.content)?;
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
    content: Vec<v3::ContentBlock>,
) -> Result<bool> {
    let steered: v3::SessionSteerResult = bridge
        .v3(
            "session/steer",
            &json!({
                "session_id": session_id,
                "turn_id": turn_id,
                "client_request_id": request_id(),
                "content": content,
            }),
        )
        .await?;
    Ok(steered.accepted)
}
