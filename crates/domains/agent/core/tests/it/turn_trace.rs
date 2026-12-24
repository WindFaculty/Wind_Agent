//! A turn records `turn` → `model` / `tool` spans and nothing about their content.
//! Own test binary: it switches the process-wide recorder on.

use windagent_agent_testkit as common;

use std::sync::Arc;

use common::*;
use serde_json::json;
use windagent_platform::trace::GLOBAL;
use windagent_session_api::{ContentBlock, TurnState};

#[tokio::test]
async fn a_turn_traces_its_model_calls_and_tools_without_content() {
    let fixture = fixture(&[("zz-private-name.md", "zz-private-body\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[
        ("read_file", json!({"path": "zz-private-name.md"})),
        ("read_file", json!({"path": "zz-private-missing.md"})),
        ("zz-private-tool", json!({})),
    ]));
    gateway.push(text_reply("zz-private-answer"));
    GLOBAL.set_enabled(true);
    let turn = session
        .prompt(
            vec![ContentBlock::Text {
                text: "zz-private-prompt".to_string(),
            }],
            None,
        )
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Completed);

    let summary = GLOBAL
        .summaries()
        .into_iter()
        .find(|trace| trace.name == "turn")
        .expect("turn trace");
    let (_, spans) = GLOBAL.trace(&summary.trace_id).expect("trace");
    let shape: Vec<_> = spans
        .iter()
        .map(|span| {
            let parent = span.parent_id.map(|id| id.get());
            (
                span.category.as_str(),
                span.name.as_str(),
                parent,
                span.error,
            )
        })
        .collect();
    assert_eq!(
        shape,
        [
            ("turn", "turn", None, false),
            ("model", "mock-1", Some(1), false),
            ("tool", "read_file", Some(1), false),
            ("tool", "read_file", Some(1), true),
            ("model", "mock-1", Some(1), false),
        ]
    );
    let dump = serde_json::to_string(&(GLOBAL.summaries(), spans)).expect("json");
    assert!(!dump.contains("zz-private"), "{dump}");
}
