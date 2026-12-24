//! Helpers shared by the API v4 end-to-end tests: a connection that speaks v4
//! over stdio and a small v3 driver for fixtures the v4 API reads.

use std::time::Duration;

use serde_json::{Value, json};

use super::{HostProcess, ProfileFixture, WorkspaceFixture};

/// A connection that speaks v4.
pub struct Client {
    pub host: HostProcess,
    next_id: u64,
}

impl Client {
    pub fn open(profile: &ProfileFixture) -> (Self, Value) {
        Self::with_host(HostProcess::spawn(profile))
    }

    pub fn open_with_env(profile: &ProfileFixture, extra: &[(&str, String)]) -> (Self, Value) {
        Self::with_host(HostProcess::spawn_with_env(profile, true, extra))
    }

    /// Keeps what the host writes to stderr in `log`.
    pub fn open_logged(
        profile: &ProfileFixture,
        extra: &[(&str, String)],
        log: &std::path::Path,
    ) -> (Self, Value) {
        Self::with_host(HostProcess::spawn_with_env_and_stderr(
            profile,
            true,
            extra,
            Some(log),
        ))
    }

    fn with_host(host: HostProcess) -> (Self, Value) {
        let mut client = Self { host, next_id: 1 };
        let hello = client.call(
            "system.handshake",
            json!({ "api_version": 4, "client": { "name": "test", "version": "1" } }),
        );
        (client, hello)
    }

    pub fn reply(&mut self, method: &str, params: Value) -> Value {
        self.reply_within(method, params, Duration::from_secs(60))
    }

    /// For work that takes minutes, such as the first boot of a machine.
    pub fn reply_within(&mut self, method: &str, params: Value, limit: Duration) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.host.send(&json!({
            "jsonrpc": "2.0", "id": id, "method": method, "params": params,
            "request_id": format!("r{id}"),
        }));
        self.host
            .wait_for(limit, |message| message["id"] == id)
            .unwrap_or_else(|| panic!("no reply to {method}"))
    }

    pub fn call(&mut self, method: &str, params: Value) -> Value {
        let mut reply = self.reply(method, params);
        assert!(reply.get("error").is_none(), "{method}: {reply}");
        reply["result"].take()
    }

    pub fn error(&mut self, method: &str, params: Value) -> Value {
        let mut reply = self.reply(method, params);
        assert!(reply.get("error").is_some(), "{method}: {reply}");
        reply["error"]["data"].take()
    }

    pub fn event(&mut self, topic: &str, kind: &str) -> Value {
        self.event_where(topic, kind, |_| true)
    }

    /// Waits for an event of `kind` on `topic` whose data matches `wanted`,
    /// leaving events of other paths or sources for later waits.
    pub fn event_where(
        &mut self,
        topic: &str,
        kind: &str,
        wanted: impl Fn(&Value) -> bool,
    ) -> Value {
        let data = self
            .host
            .wait_for(Duration::from_secs(30), |message| {
                message["method"] == "event"
                    && message["params"]["topic"] == topic
                    && message["params"]["type"] == kind
                    && wanted(&message["params"]["data"])
            })
            .unwrap_or_else(|| panic!("no matching {kind} on {topic}"));
        data["params"]["data"].clone()
    }

    pub fn close(mut self) {
        self.call("system.shutdown", json!({}));
        let status = self
            .host
            .wait_for_exit(Duration::from_secs(10))
            .expect("the host stops after system.shutdown");
        assert!(status.success(), "{status}");
    }
}

/// Runs one turn over v3 and returns the workspace and the session.
pub fn talk_over_v3(profile: &ProfileFixture, workspace: &WorkspaceFixture) -> (String, String) {
    let mut host = HostProcess::spawn(profile);
    host.initialize();
    let key = json!({ "provider_id": "mock", "value": "wa-test-key" });
    let saved = host.request("debug/set_test_credential", key);
    assert!(saved.get("error").is_none(), "{saved}");
    let workspace_id = host.open_workspace(workspace.path());
    let session_id = host.new_session(&workspace_id, "mock");
    host.prompt(&session_id, "xin chào");
    host.wait_for_turn_completed(&session_id, Duration::from_secs(30));
    assert!(host.shutdown().success());
    (workspace_id, session_id)
}
