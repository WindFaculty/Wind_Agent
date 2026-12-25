//! The `code_graph` tool in a real host process with a scripted provider.

use crate::common;

use std::time::Duration;

use common::v4::Client;
use common::{MockProvider, MockStep, ProfileFixture, WorkspaceFixture, tool};
use serde_json::{Value, json};

const WAIT: Duration = Duration::from_secs(60);

/// `None` leaves the setting out, as in a profile that never saw it.
fn enable(profile: &ProfileFixture, enabled: Option<bool>) {
    let mut settings =
        serde_json::to_value(windagent_runtime_host::base::settings::default_settings())
            .expect("settings");
    if let Some(enabled) = enabled {
        settings["code_graph"] = json!({ "agent_tool": enabled });
    } else if let Some(settings) = settings.as_object_mut() {
        settings.remove("code_graph");
    }
    settings["default_execution"] = json!("host");
    settings["host_permission_mode"] = json!("ask");
    settings["enabled_paid_models"] = json!([
        { "provider_id": "mock-1", "model_id": "mock-1" },
        { "provider_id": "mock-2", "model_id": "mock-2" },
    ]);
    std::fs::write(
        profile.root().join("config").join("settings.json"),
        serde_json::to_vec_pretty(&settings).expect("encode"),
    )
    .expect("write settings");
}

struct Run {
    client: Client,
    session: String,
    _profile: ProfileFixture,
}

fn start(
    workspace: &WorkspaceFixture,
    providers: &[(&str, &MockProvider)],
    enabled: impl Into<Option<bool>>,
) -> Run {
    let profile = ProfileFixture::new();
    let catalog: Vec<_> = providers
        .iter()
        .map(|(id, mock)| ((*id).to_string(), mock.port))
        .collect();
    profile.write_catalog(&catalog);
    enable(&profile, enabled.into());
    let (mut client, _) = Client::open(&profile);
    for (id, _) in providers {
        client.store_key(id, "wa-test-key-123456");
    }
    let workspace_id = client.open_workspace(workspace.path());
    let session = client.new_session(&workspace_id, providers[0].0);
    let session_topic = format!("session:{session}");
    client.subscribe(&[&session_topic, "approval"]);
    Run {
        client,
        session,
        _profile: profile,
    }
}

impl Run {
    /// Prompts and approves whatever the turn asks for until it ends.
    fn turn(&mut self, text: &str) {
        let turn_id = self.client.prompt(&self.session, text);
        let session_topic = format!("session:{}", self.session);
        loop {
            let message = self
                .client
                .host
                .wait_for(WAIT, |message| {
                    if message["method"] != "event" {
                        return false;
                    }
                    let params = &message["params"];
                    (params["topic"] == session_topic
                        && params["type"] == "turn.updated"
                        && params["data"]["turn_id"] == turn_id
                        && matches!(
                            params["data"]["state"].as_str(),
                            Some("completed" | "cancelled" | "failed" | "interrupted")
                        ))
                        || (params["topic"] == "approval"
                            && params["type"] == "approval.requested"
                            && params["data"]["source"]["session_id"] == self.session)
                })
                .expect("turn progresses");
            let params = &message["params"];
            if params["type"] == "turn.updated" {
                assert_eq!(params["data"]["state"], "completed", "{params}");
                return;
            }
            self.client.call(
                "approval.decide",
                json!({
                    "approval_id": params["data"]["approval_id"],
                    "decision": "allow",
                }),
            );
        }
    }
}

fn graph_call(arguments: Value) -> MockStep {
    MockStep::ToolCalls(vec![tool("code_graph", arguments)])
}

fn done() -> MockStep {
    MockStep::Text("xong".to_string())
}

fn tool_names(request: &Value) -> Vec<String> {
    request["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .filter_map(|tool| tool["function"]["name"].as_str().map(str::to_string))
        .collect()
}

/// Text of the tool results in the last request, oldest first.
fn results(mock: &MockProvider) -> Vec<String> {
    let requests = mock.requests();
    requests.last().expect("a request")["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .filter(|message| message["role"] == "tool")
        .map(|message| message["content"].to_string())
        .collect()
}

fn workspace() -> WorkspaceFixture {
    WorkspaceFixture::new(&[
        (
            "src/lib.rs",
            "pub fn alpha() {\n    beta();\n}\n\npub fn beta() {}\n",
        ),
        ("secrets.ts", "export function zzSecretThing() {}\n"),
    ])
}

#[test]
fn the_tool_answers_and_sees_what_it_just_wrote() {
    let mock = MockProvider::start(vec![
        graph_call(json!({ "action": "neighbors", "id": "src/lib.rs#alpha", "direction": "out" })),
        MockStep::ToolCalls(vec![tool(
            "write_file",
            json!({ "path": "src/added.rs", "content": "pub fn gamma_added() {}\n" }),
        )]),
        graph_call(json!({ "action": "search", "query": "gamma_added" })),
        graph_call(json!({ "action": "search", "query": "zzSecretThing" })),
        done(),
    ]);
    let workspace = workspace();
    let mut run = start(&workspace, &[("mock-1", &mock)], true);
    run.turn("tra cứu rồi thêm hàm");

    let results = results(&mock);
    assert!(
        results[0].contains("src/lib.rs#alpha:") && results[0].contains(" -> beta"),
        "{}",
        results[0]
    );
    assert!(
        results[2].contains("src/added.rs#gamma_added:1"),
        "{}",
        results[2]
    );
    assert!(results[2].contains("index ready"), "{}", results[2]);
    assert!(results[3].contains("0 matches"), "{}", results[3]);
    assert!(!results[3].contains("secrets.ts"), "{}", results[3]);
    run.client.close();
}

#[test]
fn switched_off_the_tools_and_the_instructions_are_unchanged() {
    let first_request = |enabled: Option<bool>| {
        let mock = MockProvider::start(vec![done()]);
        let workspace = workspace();
        let mut run = start(&workspace, &[("mock-1", &mock)], enabled);
        run.turn("chào");
        run.client.close();
        let request = &mock.requests()[0];
        let system = request["messages"][0]["content"].to_string();
        (request["tools"].clone(), system)
    };
    let (off, system_off) = first_request(Some(false));
    let (mut on, system_on) = first_request(Some(true));
    let (unset, _) = first_request(None);
    assert_eq!(unset, on, "the tool is on unless switched off");
    // Without a word in the instructions the model never tries the tool.
    assert!(system_on.contains("`code_graph`"), "{system_on}");
    assert!(!system_off.contains("code_graph"), "{system_off}");
    let names = on.as_array_mut().expect("tools");
    let before = names.len();
    names.retain(|tool| tool["function"]["name"] != "code_graph");
    assert_eq!(names.len() + 1, before);
    assert_eq!(on, off);
}

#[test]
fn a_child_session_has_the_tool_too() {
    let parent = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "spawn_agent",
            json!({
                "agent": "internal",
                "task": "ai gọi beta",
                "model_ref": "mock-2/mock-2",
                "isolation": "shared",
            }),
        )]),
        done(),
    ]);
    let child = MockProvider::start(vec![
        graph_call(json!({ "action": "neighbors", "id": "src/lib.rs#beta", "direction": "in" })),
        done(),
    ]);
    let workspace = workspace();
    let mut run = start(&workspace, &[("mock-1", &parent), ("mock-2", &child)], true);
    run.turn("nhờ agent con");
    assert!(tool_names(&child.requests()[0]).contains(&"code_graph".to_string()));
    let results = results(&child);
    assert!(
        results[0].contains("src/lib.rs#alpha:") && results[0].contains(" -> beta"),
        "{}",
        results[0]
    );
    run.client.close();
}
