//! One ephemeral Codex thread per WindAgent model step. WindAgent retains
//! ownership of history, approvals and tool execution.
use super::{Server, unavailable};
use crate::{
    FinishReason, GatewayError, ModelEvent, ModelRequest, ToolChoice, ToolKindIr, Usage,
    adapters::{StreamTimeouts, openai_responses},
    translate::apply_patch::custom_parameters,
};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};
use tokio::time::{Instant, timeout, timeout_at};
use tokio_util::sync::CancellationToken;

fn dynamic_tools(req: &ModelRequest) -> Vec<Value> {
    req.tools
        .iter()
        .enumerate()
        .filter(|(_, tool)| match &req.tool_choice {
            ToolChoice::None => false,
            ToolChoice::Named(name) => &tool.name == name,
            _ => true,
        })
        .map(|(i, tool)| {
            let schema = match &tool.kind {
                ToolKindIr::Function => tool.parameters.clone(),
                ToolKindIr::Custom { format } => custom_parameters(format.as_ref()),
            };
            json!({"type":"function","name":format!("wind_{i}"),
            "description":format!("{}: {}", tool.name, tool.description),"inputSchema":schema})
        })
        .collect()
}

fn history_and_input(req: &ModelRequest) -> (Vec<Value>, Vec<Value>) {
    let mut body = openai_responses::request_body(req);
    let mut history = body["input"]
        .as_array_mut()
        .map(std::mem::take)
        .unwrap_or_default();
    let mut input = vec![];
    if history.last().is_some_and(|item| item["role"] == "user")
        && let Some(last) = history.pop()
        && let Some(parts) = last["content"].as_array()
    {
        for part in parts {
            input.push(if part["type"] == "input_image" {
                json!({"type":"image","url":part["image_url"]})
            } else {
                json!({"type":"text","text":part["text"],"text_elements":[]})
            });
        }
    }
    for item in &mut history {
        if item.get("role").is_some() {
            item["type"] = json!("message");
        }
        if item["type"] == "function_call"
            && let Some(i) = req.tools.iter().position(|tool| item["name"] == tool.name)
        {
            item["name"] = json!(format!("wind_{i}"));
        }
    }
    if input.is_empty() {
        input.push(json!({"type":"text","text":"Continue the current task using the preceding results.","text_elements":[]}));
    }
    (history, input)
}

async fn start_turn(
    server: &mut Server,
    req: &ModelRequest,
) -> Result<(String, String), GatewayError> {
    let model = req.model.model_id.as_str();
    let start = server.call("thread/start",json!({
        "model":model,"modelProvider":"openai","allowProviderModelFallback":false,
        "ephemeral":true,"approvalPolicy":"never","sandbox":"read-only","environments":[],
        "baseInstructions":format!("{}\nUse only the supplied wind_* functions for actions. Their descriptions identify the original WindAgent tool names. Do not use built-in tools.",req.system),
        "dynamicTools":dynamic_tools(req)
    })).await?;
    if start["modelProvider"] != "openai"
        || start["model"] != model
        || start["sandbox"]["type"] != "readOnly"
    {
        return Err(unavailable());
    }
    let thread = start["thread"]["id"].as_str().ok_or_else(unavailable)?;
    let (history, input) = history_and_input(req);
    if !history.is_empty() {
        server
            .call(
                "thread/inject_items",
                json!({"threadId":thread,"items":history}),
            )
            .await?;
    }
    let turn = server
        .call(
            "turn/start",
            json!({
                "threadId":thread,"input":input,"effort":req.reasoning_effort.map(|e|e.as_str()),
                "environments":[]
            }),
        )
        .await?;
    Ok((
        thread.to_owned(),
        turn["turn"]["id"]
            .as_str()
            .ok_or_else(unavailable)?
            .to_owned(),
    ))
}

fn turn_error(error: &Value) -> GatewayError {
    match error["codexErrorInfo"].as_str() {
        Some("unauthorized") => GatewayError::Auth,
        Some("usageLimitExceeded" | "sessionBudgetExceeded") => GatewayError::Client {
            status: 429,
            body: "Đã hết hạn mức Codex. Mở Provider → OpenAI · Codex → Xem hạn mức để kiểm tra thời điểm đặt lại.".into(),
        },
        Some("rateLimitExceeded") => {
            GatewayError::RateLimited {
                retry_after: Duration::from_secs(60),
            }
        }
        Some("serverOverloaded") => GatewayError::Overloaded { retry_after: None },
        _ => GatewayError::Client {
            status: 400,
            body: "Codex không hoàn thành lượt trả lời.".into(),
        },
    }
}

fn event(
    msg: &Value,
    req: &ModelRequest,
    emit: &mut (dyn FnMut(ModelEvent) + Send),
) -> Result<bool, GatewayError> {
    let params = &msg["params"];
    match msg["method"].as_str() {
        Some("item/agentMessage/delta") => {
            let delta = params["delta"].as_str().ok_or_else(unavailable)?;
            emit(ModelEvent::TextDelta(delta.into()));
        }
        Some("item/reasoning/summaryTextDelta") => {
            if let Some(text) = params["delta"].as_str() {
                emit(ModelEvent::ReasoningDelta {
                    text: text.into(),
                    signature: None,
                });
            }
        }
        Some("thread/tokenUsage/updated") => {
            let usage = &params["tokenUsage"]["total"];
            emit(ModelEvent::Usage(Usage {
                input: usage["inputTokens"].as_u64().unwrap_or_default(),
                output: usage["outputTokens"].as_u64().unwrap_or_default(),
                cache_read: usage["cachedInputTokens"].as_u64(),
                cache_write: usage["cacheWriteInputTokens"].as_u64(),
                reasoning: usage["reasoningOutputTokens"].as_u64(),
            }));
        }
        Some("item/tool/call") => {
            // Stop here. The normal WindAgent loop executes this one request
            // after validation and replays its result into the next step.
            let name = params["tool"].as_str().ok_or_else(unavailable)?;
            let i = name
                .strip_prefix("wind_")
                .and_then(|s| s.parse::<usize>().ok())
                .ok_or_else(unavailable)?;
            let tool = req.tools.get(i).ok_or_else(unavailable)?;
            if !params["namespace"].is_null()
                || !params["arguments"].is_object()
                || matches!(&req.tool_choice, ToolChoice::None)
                || matches!(&req.tool_choice, ToolChoice::Named(n) if n != &tool.name)
            {
                return Err(unavailable());
            }
            let id = params["callId"]
                .as_str()
                .ok_or_else(unavailable)?
                .to_owned();
            emit(ModelEvent::ToolCallStart {
                index: 0,
                id,
                name: tool.name.clone(),
            });
            emit(ModelEvent::ToolCallArgsDelta {
                index: 0,
                delta: params["arguments"].to_string(),
            });
            emit(ModelEvent::Finish {
                reason: FinishReason::ToolCalls,
            });
            return Ok(true);
        }
        Some("turn/completed") => {
            match params["turn"]["status"].as_str() {
                Some("completed") => emit(ModelEvent::Finish {
                    reason: FinishReason::Stop,
                }),
                Some("interrupted") => return Err(GatewayError::Cancelled),
                _ => return Err(turn_error(&params["turn"]["error"])),
            }
            return Ok(true);
        }
        Some("error") if params["willRetry"] != true => return Err(turn_error(&params["error"])),
        _ if msg.get("id").is_some() => return Err(unavailable()),
        _ => {}
    }
    Ok(false)
}

pub(crate) async fn stream(
    home: &Path,
    req: &ModelRequest,
    timeouts: StreamTimeouts,
    cancel: &CancellationToken,
    emit: &mut (dyn FnMut(ModelEvent) + Send),
) -> Result<(), GatewayError> {
    let run = async {
        let deadline = Instant::now() + timeouts.first_byte;
        let (mut server, thread, turn) = timeout_at(deadline, async {
            let mut server = Server::authenticated(home).await?;
            let (thread, turn) = start_turn(&mut server, req).await?;
            Ok::<_, GatewayError>((server, thread, turn))
        })
        .await
        .map_err(|_| GatewayError::Timeout)??;
        emit(ModelEvent::Started {
            provider_request_id: Some(turn.clone()),
            model_actual: Some(req.model.model_id.as_str().into()),
        });
        loop {
            let msg = timeout(timeouts.idle, server.read())
                .await
                .map_err(|_| GatewayError::Timeout)??;
            let p = &msg["params"];
            if p["threadId"].as_str().is_some_and(|id| id != thread)
                || p["turnId"]
                    .as_str()
                    .or_else(|| p["turn"]["id"].as_str())
                    .is_some_and(|id| id != turn)
            {
                continue;
            }
            if event(&msg, req, emit)? {
                return Ok(());
            }
        }
    };
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(GatewayError::Cancelled),
        result = run => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::translate::{DecodeContext, responses::decode_request};
    use windagent_protocol::v3::{CallId, ModelId, ModelRef, ProviderId};

    fn request() -> ModelRequest {
        let context = DecodeContext {
            call_id: CallId::new("test"),
            model: ModelRef {
                provider_id: ProviderId::from("openai-codex"),
                model_id: ModelId::from("fixture"),
            },
            model_alias: "fixture".into(),
        };
        decode_request(&json!({
            "input":[
                {"type":"message","role":"user","content":[{"type":"input_text","text":"read it"}]},
                {"type":"function_call","call_id":"a","name":"read_file","arguments":"{}"},
                {"type":"function_call_output","call_id":"a","output":"ok"}
            ],
            "tools":[{"type":"function","name":"read_file","description":"read file","parameters":{"type":"object"}}]
        }),&context).unwrap().request
    }

    #[test]
    fn tool_history_and_callbacks_preserve_windagent_ownership() {
        let mut req = request();
        let (items, input) = history_and_input(&req);
        assert_eq!(items[0]["type"], "message");
        assert_eq!(items[1]["name"], dynamic_tools(&req)[0]["name"]);
        assert_eq!(items[2]["call_id"], "a");
        assert_eq!(input[0]["type"], "text");
        let msg = json!({"method":"item/tool/call","params":{"tool":"wind_0","callId":"b","arguments":{"path":"src"}}});
        let mut events = vec![];
        assert!(event(&msg, &req, &mut |e| events.push(e)).unwrap());
        assert_eq!(
            events,
            vec![
                ModelEvent::ToolCallStart {
                    index: 0,
                    id: "b".into(),
                    name: "read_file".into()
                },
                ModelEvent::ToolCallArgsDelta {
                    index: 0,
                    delta: json!({"path":"src"}).to_string()
                },
                ModelEvent::Finish {
                    reason: FinishReason::ToolCalls
                },
            ]
        );
        req.tool_choice = ToolChoice::None;
        assert!(dynamic_tools(&req).is_empty());
        assert!(event(&msg, &req, &mut |_| panic!("unexpected tool")).is_err());
    }

    #[test]
    fn codex_denials_do_not_expose_upstream_error_text() {
        let err =
            |code: &str| turn_error(&json!({"codexErrorInfo":code,"message":"private-canary"}));
        assert!(!err("usageLimitExceeded").is_transient());
        assert!(
            err("usageLimitExceeded")
                .to_string()
                .contains("hạn mức Codex")
        );
        assert!(matches!(
            err("rateLimitExceeded"),
            GatewayError::RateLimited { .. }
        ));
        assert_eq!(err("unauthorized"), GatewayError::Auth);
        assert!(!err("other").to_string().contains("private-canary"));
    }
}
