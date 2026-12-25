//! Helpers shared by the end-to-end tests: a connection that speaks API v4 over
//! stdio.

use std::time::Duration;

use serde_json::{Value, json};

use super::{HostProcess, ProfileFixture, WorkspaceFixture};

/// How a [`Client`] reaches its host.
pub trait Link {
    fn send(&mut self, message: &Value);

    /// Waits for a frame matching `predicate`, keeping the others for later.
    fn wait_for(&mut self, timeout: Duration, predicate: impl Fn(&Value) -> bool) -> Option<Value>;
}

impl Link for HostProcess {
    fn send(&mut self, message: &Value) {
        HostProcess::send(self, message);
    }

    fn wait_for(&mut self, timeout: Duration, predicate: impl Fn(&Value) -> bool) -> Option<Value> {
        HostProcess::wait_for(self, timeout, predicate)
    }
}

/// A connection that speaks v4.
pub struct Client<L = HostProcess> {
    pub host: L,
    next_id: u64,
}

impl Client {
    pub fn open(profile: &ProfileFixture) -> (Self, Value) {
        Self::with_link(HostProcess::spawn(profile))
    }

    pub fn open_live(profile: &ProfileFixture) -> (Self, Value) {
        Self::with_link(HostProcess::spawn_live(profile))
    }

    pub fn open_live_logged(
        profile: &ProfileFixture,
        extra: &[(&str, String)],
        log: &std::path::Path,
    ) -> (Self, Value) {
        Self::with_link(HostProcess::spawn_with_env_and_stderr(
            profile,
            false,
            extra,
            Some(log),
        ))
    }

    pub fn close_within(mut self, limit: Duration) -> Option<std::process::ExitStatus> {
        let deadline = std::time::Instant::now() + limit;
        self.try_reply_within("system.shutdown", json!({}), limit)?;
        self.host
            .wait_for_exit(deadline.saturating_duration_since(std::time::Instant::now()))
    }

    pub fn open_with_env(profile: &ProfileFixture, extra: &[(&str, String)]) -> (Self, Value) {
        Self::with_link(HostProcess::spawn_with_env(profile, true, extra))
    }

    /// Keeps what the host writes to stderr in `log`.
    pub fn open_logged(
        profile: &ProfileFixture,
        extra: &[(&str, String)],
        log: &std::path::Path,
    ) -> (Self, Value) {
        Self::with_link(HostProcess::spawn_with_env_and_stderr(
            profile,
            true,
            extra,
            Some(log),
        ))
    }

    pub fn close(mut self) {
        self.call("system.shutdown", json!({}));
        let status = self
            .host
            .wait_for_exit(Duration::from_secs(10))
            .expect("the host stops after system.shutdown");
        assert!(status.success(), "{status}");
    }

    /// Answers the key dialog of `provider` with `key`.
    pub fn type_key(&mut self, provider: &str, key: &str) -> Value {
        std::fs::write(self.host.typed_key(), key).expect("type the key");
        let answer = self.call("credential.prompt", json!({ "provider_id": provider }));
        std::fs::remove_file(self.host.typed_key()).expect("close the dialog");
        answer
    }

    pub fn store_key(&mut self, provider: &str, key: &str) {
        let answer = self.type_key(provider, key);
        assert_eq!(answer["stored"], true, "{answer}");
    }

    pub fn topic_events(&self, topic: &str) -> Vec<Value> {
        self.host
            .received_frames()
            .into_iter()
            .filter(|message| {
                message.get("method").and_then(Value::as_str) == Some("event")
                    && message["params"]["topic"].as_str() == Some(topic)
            })
            .map(|message| message["params"].clone())
            .collect()
    }
}

impl<L: Link> Client<L> {
    pub fn try_wait_for_job(&mut self, started: &Value, limit: Duration) -> Option<Value> {
        let job_id = started["job_id"].as_str().expect("job id");
        let deadline = std::time::Instant::now() + limit;
        loop {
            let left = deadline.checked_duration_since(std::time::Instant::now())?;
            let mut reply = self.try_reply_within("job.get", json!({ "job_id": job_id }), left)?;
            assert!(reply.get("error").is_none(), "job.get: {reply}");
            let job = reply["result"].take();
            if !matches!(job["state"].as_str(), Some("queued" | "running")) {
                return Some(job);
            }
            std::thread::sleep(Duration::from_millis(50).min(left));
        }
    }

    pub fn new_session_with(&mut self, workspace_id: &str, model_ref: Value) -> String {
        let created = self.call(
            "session.create",
            json!({
                "workspace_id": workspace_id, "model_ref": model_ref,
            }),
        );
        created["session"]["session_id"]
            .as_str()
            .expect("session id")
            .to_string()
    }

    pub fn try_wait_for_turn_end(
        &mut self,
        session_id: &str,
        turn_id: &str,
        timeout: Duration,
    ) -> Option<Value> {
        self.next_event(&[&format!("session:{session_id}")], timeout, |event| {
            event["type"] == "turn.updated"
                && event["data"]["turn_id"] == turn_id
                && turn_is_terminal(&event["data"])
        })
        .map(|mut event| event["data"].take())
    }

    /// Replays a topic whose id only became known after its first events.
    pub fn subscribe_from_start(&mut self, topic: &str) {
        let subscribed = self.subscribe(&[topic]);
        let mut since = subscribed["topics"][0]["watermark"].clone();
        since["seq"] = json!(0);
        let replay = self.call(
            "event.subscribe",
            json!({ "topics": [{ "topic": topic, "since": since }] }),
        );
        assert_eq!(replay["topics"][0]["resync_required"], false, "{replay}");
    }

    pub fn try_reply_within(
        &mut self,
        method: &str,
        params: Value,
        limit: Duration,
    ) -> Option<Value> {
        let id = self.next_id;
        self.next_id += 1;
        self.host.send(&json!({
            "jsonrpc": "2.0", "id": id, "method": method, "params": params,
            "request_id": format!("r{id}"),
        }));
        self.host.wait_for(limit, |message| message["id"] == id)
    }

    pub fn update_setting(&mut self, section: &str, update: impl FnOnce(&mut Value)) {
        let current = self.call("setting.get", json!({}));
        let mut value = current["setting"][section].clone();
        update(&mut value);
        self.call(
            "setting.update",
            json!({ "expected_revision": current["setting"]["revision"], section: value }),
        );
    }

    pub fn set_orchestration(&mut self, enabled: bool) {
        self.update_setting("orchestration", |setting| {
            setting["enabled"] = json!(enabled);
            setting["min_free_disk_gb"] = json!(0);
        });
    }

    /// Waits for any of the selected events, in arrival order.
    pub fn next_event(
        &mut self,
        topics: &[&str],
        limit: Duration,
        wanted: impl Fn(&Value) -> bool,
    ) -> Option<Value> {
        self.host
            .wait_for(limit, |message| {
                let event = &message["params"];
                message["method"] == "event"
                    && event["topic"]
                        .as_str()
                        .is_some_and(|topic| topics.contains(&topic))
                    && wanted(event)
            })
            .map(|mut message| message["params"].take())
    }
    pub(super) fn with_link(host: L) -> (Self, Value) {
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

    pub fn reply_with_request_id(
        &mut self,
        method: &str,
        params: Value,
        request_id: &str,
    ) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.host.send(&json!({
            "jsonrpc": "2.0", "id": id, "method": method, "params": params,
            "request_id": request_id,
        }));
        self.host
            .wait_for(Duration::from_secs(60), |message| message["id"] == id)
            .unwrap_or_else(|| panic!("no reply to {method}"))
    }

    pub fn subscribe(&mut self, topics: &[&str]) -> Value {
        let list: Vec<Value> = topics
            .iter()
            .map(|topic| json!({ "topic": topic }))
            .collect();
        self.call("event.subscribe", json!({ "topics": list }))
    }

    pub fn open_workspace(&mut self, path: &std::path::Path) -> String {
        let opened = self.call("workspace.open", json!({ "path": path.to_string_lossy() }));
        opened["workspace_id"]
            .as_str()
            .expect("workspace id")
            .to_string()
    }

    /// Waits for a job to end and returns it.
    pub fn wait_job(&mut self, started: &Value) -> Value {
        let id = started["job_id"].as_str().expect("job id").to_string();
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        loop {
            let job = self.call("job.get", json!({ "job_id": id }));
            if job["state"] != "running" && job["state"] != "queued" {
                return job;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "job never ended: {job}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    pub fn new_session(&mut self, workspace_id: &str, model: &str) -> String {
        let created = self.call(
            "session.create",
            json!({
                "workspace_id": workspace_id,
                "model_ref": { "provider_id": model, "model_id": model },
            }),
        );
        created["session"]["session_id"]
            .as_str()
            .expect("session id")
            .to_string()
    }

    pub fn prompt(&mut self, session_id: &str, text: &str) -> String {
        let started = self.call(
            "turn.start",
            json!({
                "session_id": session_id,
                "content": [{ "type": "text", "text": text }],
            }),
        );
        started["turn"]["turn_id"]
            .as_str()
            .expect("turn id")
            .to_string()
    }

    /// Runs a turn and returns how it ended.
    pub fn talk(&mut self, session_id: &str, text: &str) -> Value {
        self.subscribe(&[&format!("session:{session_id}")]);
        let turn_id = self.prompt(session_id, text);
        self.wait_for_turn_end(session_id, &turn_id, Duration::from_secs(30))
    }

    pub fn event_where_within(
        &mut self,
        topic: &str,
        kind: &str,
        timeout: Duration,
        wanted: impl Fn(&Value) -> bool,
    ) -> Value {
        let data = self
            .host
            .wait_for(timeout, |message| {
                message["method"] == "event"
                    && message["params"]["topic"] == topic
                    && message["params"]["type"] == kind
                    && wanted(&message["params"]["data"])
            })
            .unwrap_or_else(|| panic!("no matching {kind} on {topic}"));
        data["params"]["data"].clone()
    }

    pub fn wait_for_turn_end(
        &mut self,
        session_id: &str,
        turn_id: &str,
        timeout: Duration,
    ) -> Value {
        let topic = format!("session:{session_id}");
        self.event_where_within(&topic, "turn.updated", timeout, |data| {
            data["turn_id"] == turn_id
                && matches!(
                    data["state"].as_str(),
                    Some("completed" | "cancelled" | "failed" | "interrupted")
                )
        })
    }

    /// Waits for the next turn of `session_id` to end, whichever it is.
    pub fn wait_next_turn_end(&mut self, session_id: &str, timeout: Duration) -> Value {
        let topic = format!("session:{session_id}");
        self.event_where_within(&topic, "turn.updated", timeout, |data| {
            matches!(
                data["state"].as_str(),
                Some("completed" | "cancelled" | "failed" | "interrupted")
            )
        })
    }
}

pub fn turn_is_terminal(turn: &Value) -> bool {
    matches!(
        turn["state"].as_str(),
        Some("completed" | "cancelled" | "failed" | "interrupted")
    )
}

/// Reads persisted fields that the session projection omits.
pub fn session_records(profile: &ProfileFixture, session_id: &str) -> Vec<Value> {
    let root = windagent_disk::ProfileRoot::new(profile.root().to_path_buf());
    let filename = format!("{session_id}.jsonl");
    let path = std::fs::read_dir(root.sessions_dir())
        .expect("sessions directory")
        .map(|entry| entry.expect("session year").path().join(&filename))
        .find(|path| path.is_file())
        .expect("session log");
    std::fs::read_to_string(path)
        .expect("read session log")
        .lines()
        .map(|line| serde_json::from_str(line).expect("session log record"))
        .collect()
}

/// Runs one turn in a host of its own and returns the workspace and the session.
pub fn talk(profile: &ProfileFixture, workspace: &WorkspaceFixture) -> (String, String) {
    let (mut client, _) = Client::open(profile);
    client.store_key("mock", "wa-test-key");
    let workspace_id = client.open_workspace(workspace.path());
    let session_id = client.new_session(&workspace_id, "mock");
    client.talk(&session_id, "xin chào");
    client.close();
    (workspace_id, session_id)
}

/// Opens a workspace in a host of its own, as an earlier run would have.
pub fn open_workspace(profile: &ProfileFixture, workspace: &WorkspaceFixture) -> String {
    let (mut client, _) = Client::open(profile);
    let workspace_id = client.open_workspace(workspace.path());
    client.close();
    workspace_id
}
