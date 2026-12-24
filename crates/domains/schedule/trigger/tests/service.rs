//! The service against a host that answers from memory.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;
use serde_json::json;
use tokio_util::sync::CancellationToken;
use windagent_db::Db;
use windagent_log::HostLog;
use windagent_schedule_api::OrchTriggerUpsertParams;
use windagent_trigger::{
    CiFixClaim, GhOutput, RunRequest, TriggerConfig, TriggerHost, TriggerService, TriggerStore,
    parse_webhook_bind,
};
use windagent_types::{ErrorCode, ModelRef, OrchRunId, Profile, TriggerId, WorkspaceId};

#[derive(Default)]
struct State {
    config: TriggerConfig,
    /// What `gh api` answers, by endpoint.
    github: HashMap<&'static str, String>,
    start_fails: bool,
    started: Vec<(String, String)>,
    secrets: HashMap<String, String>,
}

struct Host {
    db: Arc<Db>,
    state: Mutex<State>,
}

impl TriggerHost for Host {
    fn config(&self) -> TriggerConfig {
        self.state.lock().unwrap().config.clone()
    }

    fn workspace_root(&self, workspace: &WorkspaceId) -> Option<PathBuf> {
        (workspace.as_str() == "ws_1").then(PathBuf::new)
    }

    fn gh<'a>(
        &'a self,
        _root: &'a Path,
        args: &'a [String],
    ) -> BoxFuture<'a, Result<GhOutput, String>> {
        let state = self.state.lock().unwrap();
        let answer = match args[0].as_str() {
            "run" => Ok("error: test failed".to_string()),
            _ => state
                .github
                .get(args.last().unwrap().as_str())
                .map(|body| format!("HTTP/2.0 200 OK\nDate: now\n\n{body}"))
                .ok_or_else(|| "HTTP 500".to_string()),
        };
        Box::pin(async move { answer.map(|output| GhOutput { ok: true, output }) })
    }

    fn check_model<'a>(&'a self, _model: &'a ModelRef) -> BoxFuture<'a, Result<(), ErrorCode>> {
        Box::pin(async { Err(ErrorCode::NotFound) })
    }

    fn start_run<'a>(
        &'a self,
        request: RunRequest<'a>,
    ) -> BoxFuture<'a, Result<OrchRunId, String>> {
        Box::pin(async move {
            let mut state = self.state.lock().unwrap();
            if state.start_fails {
                return Err("internal: no worker".to_string());
            }
            let run = format!("run_{}", state.started.len() + 1);
            windagent_trigger::store::mark_event_created(
                &self.db.lock().unwrap(),
                &request.trigger.id,
                &request.event.event_id,
                &run,
                "task",
                "disp",
                "ses",
            )
            .unwrap();
            state.started.push((
                request.event.event_id.clone(),
                request.text.task_spec.clone(),
            ));
            Ok(OrchRunId::from(run))
        })
    }

    fn read_secret(&self, target: &str) -> Result<Option<String>, String> {
        Ok(self.state.lock().unwrap().secrets.get(target).cloned())
    }

    fn write_secret(&self, target: &str, secret: &str) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        state.secrets.insert(target.into(), secret.into());
        Ok(())
    }

    fn delete_secret(&self, target: &str) -> Result<(), String> {
        self.state.lock().unwrap().secrets.remove(target);
        Ok(())
    }
}

struct Fixture {
    host: Arc<Host>,
    service: TriggerService,
    _dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(Db::open(dir.path().join("work.db")).unwrap());
        let host = Arc::new(Host {
            db: Arc::clone(&db),
            state: Mutex::default(),
        });
        host.state.lock().unwrap().config.enabled = true;
        let service = TriggerService::new(
            TriggerStore::open(db).unwrap(),
            Arc::clone(&host) as Arc<dyn TriggerHost>,
            Arc::new(HostLog::new(dir.path().join("logs"))),
            Profile::Dev,
            dir.path().to_path_buf(),
            CancellationToken::new(),
        );
        Self {
            host,
            service,
            _dir: dir,
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.host.state.lock().unwrap()
    }

    fn failed_runs(&self, runs: &[(u64, &str)]) {
        let items: Vec<_> = runs
            .iter()
            .map(|(id, actor)| {
                json!({ "id": id, "name": "CI", "conclusion": "failure",
                        "head_branch": "main", "actor": { "login": actor } })
            })
            .collect();
        self.state().github.insert(
            "repos/owner/repo/actions/runs",
            json!({ "workflow_runs": items }).to_string(),
        );
    }
}

fn params(value: serde_json::Value) -> OrchTriggerUpsertParams {
    serde_json::from_value(value).unwrap()
}

fn github(max_runs_per_hour: u64) -> OrchTriggerUpsertParams {
    params(json!({ "trigger": {
        "id": "ci", "name": "CI", "kind": "github_poll", "workspace_id": "ws_1",
        "github_poll": { "repo": "owner/repo", "events": ["check_failed"] },
        "template": {
            "objective_template": "Fix {repo}", "task_title_template": "Fix {event_id}",
            "task_spec_template": "{untrusted_content}",
            "max_runs_per_hour": max_runs_per_hour, "cooldown_secs": 0
        },
        "allowed_actors": ["alice"]
    } }))
}

fn webhook(secret: Option<&str>) -> OrchTriggerUpsertParams {
    let mut value = json!({ "trigger": {
        "id": "hook", "name": "Hook", "kind": "webhook", "workspace_id": "ws_1",
        "webhook": {},
        "template": {
            "objective_template": "Fix {repo}", "task_title_template": "Fix {event_id}",
            "task_spec_template": "{untrusted_content}"
        },
        "allowed_actors": ["alice"]
    } });
    if let Some(secret) = secret {
        value["webhook_secret"] = json!(secret);
    }
    params(value)
}

#[tokio::test]
async fn an_event_starts_one_run_and_only_for_allowed_actors() {
    let fixture = Fixture::new();
    let trigger = TriggerId::from("ci");
    fixture.service.upsert(github(0)).await.unwrap();
    fixture.failed_runs(&[(1, "Alice"), (2, "mallory")]);

    let first = fixture.service.poll(&trigger).await.unwrap();
    assert_eq!((first.events, first.runs_created), (2, 1), "{first:?}");
    let again = fixture.service.poll(&trigger).await.unwrap();
    assert_eq!((again.events, again.runs_created), (0, 0), "{again:?}");

    let started = fixture.state().started.clone();
    assert_eq!(started.len(), 1);
    assert_eq!(started[0].0, "check_failed:owner/repo:1");
    assert!(started[0].1.contains("error: test failed"), "{started:?}");
    let listed = fixture.service.list().unwrap();
    assert_eq!(listed.states[0].runs_created.unwrap().get(), 1);
}

#[tokio::test]
async fn the_hourly_limit_holds_back_the_rest() {
    let fixture = Fixture::new();
    fixture.service.upsert(github(1)).await.unwrap();
    fixture.failed_runs(&[(1, "alice"), (2, "alice")]);
    let polled = fixture.service.poll(&TriggerId::from("ci")).await.unwrap();
    assert_eq!((polled.events, polled.runs_created), (2, 1), "{polled:?}");
}

#[tokio::test]
async fn an_event_whose_run_did_not_start_can_be_fixed_by_hand() {
    let fixture = Fixture::new();
    let workspace = WorkspaceId::from("ws_1");
    fixture.service.upsert(github(0)).await.unwrap();
    fixture.failed_runs(&[(7, "alice")]);
    fixture.state().start_fails = true;
    let polled = fixture.service.poll(&TriggerId::from("ci")).await.unwrap();
    assert_eq!((polled.events, polled.runs_created), (1, 0), "{polled:?}");

    let CiFixClaim::Claimed { event_id } = fixture.service.claim_ci_fix(&workspace, "7").unwrap()
    else {
        panic!("the failed event must not hold the claim");
    };
    assert!(matches!(
        fixture.service.claim_ci_fix(&workspace, "7").unwrap(),
        CiFixClaim::InProgress
    ));
    fixture.service.fail_ci_fix(&event_id, "gone").unwrap();
}

#[tokio::test]
async fn the_run_of_a_trigger_answers_a_request_by_hand() {
    let fixture = Fixture::new();
    fixture.service.upsert(github(0)).await.unwrap();
    fixture.failed_runs(&[(7, "alice")]);
    fixture.service.poll(&TriggerId::from("ci")).await.unwrap();
    let claim = fixture
        .service
        .claim_ci_fix(&WorkspaceId::from("ws_1"), "7")
        .unwrap();
    let CiFixClaim::Existing { run_id, .. } = claim else {
        panic!("{claim:?}");
    };
    assert_eq!(run_id.as_str(), "run_1");
}

#[tokio::test]
async fn a_webhook_needs_a_secret_that_is_kept_until_it_is_removed() {
    let fixture = Fixture::new();
    let missing = fixture.service.upsert(webhook(None)).await.unwrap_err();
    assert_eq!(missing.code, ErrorCode::InvalidParams);
    let short = fixture
        .service
        .upsert(webhook(Some("short")))
        .await
        .unwrap_err();
    assert_eq!(short.code, ErrorCode::InvalidParams);

    let secret = "0123456789abcdef";
    let saved = fixture.service.upsert(webhook(Some(secret))).await.unwrap();
    assert!(saved.trigger.has_secret);
    fixture.service.upsert(webhook(None)).await.unwrap();
    assert!(fixture.service.list().unwrap().triggers[0].has_secret);

    assert!(fixture.service.remove(&saved.trigger.id).unwrap().removed);
    assert!(fixture.state().secrets.is_empty());
    assert!(!fixture.service.remove(&saved.trigger.id).unwrap().removed);
}

#[tokio::test]
async fn refusals_name_their_reason() {
    let fixture = Fixture::new();
    let mut unknown = github(0);
    unknown.trigger.workspace_id = WorkspaceId::from("ws_2");
    let error = fixture.service.upsert(unknown).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);

    let mut external = github(0);
    external.trigger.template.agent = "codex".to_string();
    let error = fixture.service.upsert(external).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::PolicyDenied);

    let missing = TriggerId::from("nope");
    let error = fixture.service.poll(&missing).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    fixture.state().config.enabled = false;
    let error = fixture.service.poll(&missing).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::PolicyDenied);
}

#[test]
fn webhook_bind_accepts_only_loopback_literals() {
    assert!(parse_webhook_bind("127.0.0.1").is_ok());
    assert!(parse_webhook_bind("::1").is_ok());
    for bad in ["0.0.0.0", "::", "192.168.1.5", "8.8.8.8", "localhost", ""] {
        assert!(parse_webhook_bind(bad).is_err(), "{bad}");
    }
}
