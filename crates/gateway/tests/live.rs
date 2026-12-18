//! Manual live check. The orchestrator runs this with `--ignored` after keys
//! are stored in Credential Manager: `WindAgentV2.Dev/nvidia` and
//! `WindAgentV2.Dev/openrouter`. Keys are never printed.

use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use tokio_util::sync::CancellationToken;
use windagent_gateway::{
    FinishReason, Gateway, GatewayConfig, GatewayError, Message, ModelEvent, ModelRequest,
    NoopUsageSink, Part, Role, ToolChoice,
};
use windagent_protocol::Profile;
use windagent_protocol::v3::{CallId, ModelId, ModelRef, ProviderId};

#[tokio::test]
#[ignore = "requires real API keys in Credential Manager"]
async fn live_nvidia_and_openrouter_stream_one_short_prompt() {
    let catalog_path = std::env::temp_dir().join("windagent-gateway-live-models.user.json");
    let config =
        GatewayConfig::new(catalog_path, Profile::Dev).with_idle_timeout(Duration::from_secs(120));
    let gateway =
        Gateway::with_platform_credentials(config, Arc::new(NoopUsageSink)).expect("gateway");

    for (provider, model) in [
        ("nvidia", "minimaxai/minimax-m3.1-flash"),
        ("openrouter", "recursive/flint-v1.1:free"),
    ] {
        let request = ModelRequest {
            call_id: CallId::new(format!("live-{provider}")),
            model: ModelRef {
                provider_id: ProviderId::new(provider),
                model_id: ModelId::new(model),
            },
            system: String::new(),
            messages: vec![Message {
                role: Role::User,
                parts: vec![Part::Text(
                    "Reply with one short sentence about the sea.".into(),
                )],
            }],
            tools: Vec::new(),
            tool_choice: ToolChoice::Auto,
            max_output_tokens: Some(64),
            temperature: Some(0.0),
            reasoning_effort: None,
            stop: Vec::new(),
            background: false,
            spend_scope: None,
            budget_exemptions: Vec::new(),
        };
        let mut stream = Box::pin(Gateway::stream(&gateway, request, CancellationToken::new()));
        let mut events = Vec::new();
        let mut error = None;
        let outcome = tokio::time::timeout(Duration::from_secs(180), async {
            while let Some(item) = stream.next().await {
                match item {
                    Ok(event) => events.push(event),
                    Err(failure) => {
                        error = Some(failure);
                        break;
                    }
                }
            }
        })
        .await;
        if outcome.is_err() {
            panic!("{provider} timed out");
        }
        match error {
            Some(GatewayError::Auth) => panic!(
                "{provider}: no usable key in Credential Manager (WindAgentV2.Dev/{provider})"
            ),
            Some(failure) => panic!("{provider} failed: {failure}"),
            None => {}
        }
        let text: String = events
            .iter()
            .filter_map(|event| match event {
                ModelEvent::TextDelta(delta) => Some(delta.as_str()),
                _ => None,
            })
            .collect();
        assert!(!text.trim().is_empty(), "{provider} returned no text");
        assert!(
            events.iter().any(|event| matches!(
                event,
                ModelEvent::Finish {
                    reason: FinishReason::Stop | FinishReason::Length
                }
            )),
            "{provider} did not finish"
        );
    }
}
