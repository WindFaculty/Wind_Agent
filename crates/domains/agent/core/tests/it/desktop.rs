//! `desktop_observe` through the real permission flow, with a fake host
//! service. No window is read or touched.

use windagent_agent_testkit as common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use futures_util::future::BoxFuture;
use serde_json::json;
use tokio_util::sync::CancellationToken;
use windagent_policy::Action;
use windagent_policy_api::PermissionDecision;
use windagent_session_api::ContentBlock;
use windagent_tools_gui::desktop::{DesktopAct, DesktopCall, DesktopObserve, DesktopService};
use windagent_types::{RequestId, SessionId};

const SECRET: &str = "NỘI-DUNG-MÀN-HÌNH";

#[derive(Default)]
struct FakeService {
    executed: AtomicUsize,
    models: Mutex<Vec<String>>,
}

impl DesktopService for FakeService {
    fn plan<'a>(
        &'a self,
        _session: &'a SessionId,
        model: &'a str,
        _call: &'a DesktopCall,
    ) -> BoxFuture<'a, Result<Option<Action>, String>> {
        self.models.lock().expect("models").push(model.to_string());
        Box::pin(async {
            Ok(Some(Action::DesktopControl {
                app: r"C:\Apps\notes.exe".into(),
                operation: "đọc cửa sổ".into(),
                target: String::new(),
                notice: String::new(),
                sensitive: true,
            }))
        })
    }

    fn execute<'a>(
        &'a self,
        _session: &'a SessionId,
        _call: &'a DesktopCall,
        _approved: Option<&'a Action>,
    ) -> BoxFuture<'a, Result<String, String>> {
        self.executed.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(SECRET.to_string()) })
    }

    fn stopped(&self, _session: &SessionId) -> CancellationToken {
        CancellationToken::new()
    }
}

/// Runs one `desktop_observe`, answering the approval with `decision`, and
/// returns what the model receives plus everything sent to the UI.
async fn observe(service: &Arc<FakeService>, decision: PermissionDecision) -> (String, String) {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, sink) = new_session(&fixture, "mock-1").await;
    let service: Arc<dyn DesktopService> = service.clone();
    session
        .register_tool(Arc::new(DesktopObserve(Arc::clone(&service))))
        .expect("observe");
    session
        .register_tool(Arc::new(DesktopAct(service)))
        .expect("act");
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[(
        "desktop_observe",
        json!({"window": "window:1"}),
    )]));
    gateway.push(text_reply("xong"));
    let turn = session
        .prompt(
            vec![ContentBlock::Text {
                text: "đọc".into()
            }],
            None,
        )
        .await
        .expect("prompt");
    let run_session = Arc::clone(&session);
    let run_gateway = Arc::new(gateway.clone());
    let handle = tokio::spawn(async move { run_session.run_turn(&turn, run_gateway).await });
    let event = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(event) = permission_events(&sink).into_iter().next() {
                return event;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("approval requested");
    assert_eq!(event.category, "DesktopControl");
    session
        .permissions()
        .respond(
            &RequestId::from(event.request_id.as_str()),
            decision,
            &event.token,
        )
        .expect("respond");
    handle.await.expect("join").expect("run");
    let requests = gateway.requests();
    (
        request_text(requests.last().expect("second request")),
        format!("{:?}", session_updates(&sink)),
    )
}

#[tokio::test]
async fn denied_observation_releases_nothing() {
    let service = Arc::new(FakeService::default());
    let (model_sees, ui_sees) = observe(&service, PermissionDecision::Deny).await;
    assert_eq!(service.executed.load(Ordering::SeqCst), 0);
    assert!(!model_sees.contains(SECRET), "{model_sees}");
    assert!(!ui_sees.contains(SECRET), "{ui_sees}");
    assert_eq!(*service.models.lock().expect("models"), ["mock/mock-1"]);
}

#[tokio::test]
async fn allowed_observation_is_wrapped_as_untrusted_screen_text() {
    let service = Arc::new(FakeService::default());
    let (model_sees, _) = observe(&service, PermissionDecision::AllowOnce).await;
    assert_eq!(service.executed.load(Ordering::SeqCst), 1);
    assert!(model_sees.contains("<untrusted"), "{model_sees}");
    assert!(model_sees.contains(SECRET), "{model_sees}");
}
