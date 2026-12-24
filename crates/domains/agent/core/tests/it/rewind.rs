use windagent_agent_testkit as common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use futures_util::StreamExt as _;
use futures_util::future::BoxFuture;
use futures_util::stream;
use serde_json::json;
use tokio::sync::{Mutex as AsyncMutex, Notify};
use tokio_util::sync::CancellationToken;
use windagent_agent::session::{Session, SessionLoadParams};
use windagent_agent_api::checkpoint::{CapturedCheckpoint, CheckpointService};
use windagent_agent_api::item::Item;
use windagent_agent_context::window::{
    ContextLogEntry, build_messages, build_messages_from_log, replay_context,
};
use windagent_gateway::{GatewayError, ModelEvent, ModelGateway, ModelRequest};
use windagent_session_api::{CheckpointKind, ContentBlock, RewindScope, SessionUpdate, TurnState};
use windagent_types::{ItemId, SessionId, TurnId};

fn text(content: &str) -> Vec<ContentBlock> {
    vec![ContentBlock::Text {
        text: content.to_string(),
    }]
}

#[derive(Default)]
struct RecordingCheckpointService {
    calls: Mutex<Vec<(&'static str, TurnId, u64)>>,
    counter: Mutex<u64>,
    workspace_lock: AsyncMutex<()>,
    end_entered: Notify,
}

impl RecordingCheckpointService {
    fn calls(&self) -> Vec<(&'static str, TurnId, u64)> {
        self.calls.lock().expect("lock").clone()
    }
}

impl CheckpointService for RecordingCheckpointService {
    fn capture_turn_start<'a>(
        &'a self,
        _session_id: &'a SessionId,
        turn_id: &'a TurnId,
        seq: u64,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<CapturedCheckpoint>, String>> {
        Box::pin(async move {
            let _guard = self.workspace_lock.lock().await;
            let mut n = self.counter.lock().expect("lock");
            *n += 1;
            let id = format!("cp-{}", *n);
            self.calls
                .lock()
                .expect("lock")
                .push(("turn_start", turn_id.clone(), seq));
            Ok(Some(CapturedCheckpoint {
                checkpoint_id: id,
                files_changed: 0,
            }))
        })
    }

    fn capture_turn_end<'a>(
        &'a self,
        _session_id: &'a SessionId,
        turn_id: &'a TurnId,
        seq: u64,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<CapturedCheckpoint>, String>> {
        Box::pin(async move {
            self.end_entered.notify_one();
            let _guard = self.workspace_lock.lock().await;
            let mut n = self.counter.lock().expect("lock");
            *n += 1;
            let id = format!("cp-{}", *n);
            self.calls
                .lock()
                .expect("lock")
                .push(("turn_end", turn_id.clone(), seq));
            Ok(Some(CapturedCheckpoint {
                checkpoint_id: id,
                files_changed: 1,
            }))
        })
    }
}

#[test]
fn replay_context_composes_multiple_rewinds_and_discards_covered_compaction() {
    let fixture = fixture(&[("a.txt", "hello\n")]);
    let t1 = TurnId::from("t1");
    let t2 = TurnId::from("t2");
    let t3 = TurnId::from("t3");
    let t4 = TurnId::from("t4");

    let user = |id: &str, turn: &TurnId, msg: &str| Item::UserMessage {
        item_id: ItemId::from(id),
        turn_id: turn.clone(),
        content: text(msg),
        system: false,
    };
    let assistant = |id: &str, turn: &TurnId, msg: &str| Item::AssistantMessage {
        item_id: ItemId::from(id),
        turn_id: turn.clone(),
        text: msg.to_string(),
        reasoning: None,
        tool_calls: Vec::new(),
    };

    let entries = vec![
        ContextLogEntry::Item {
            seq: 2,
            item: user("i1", &t1, "turn 1 user"),
        },
        ContextLogEntry::Item {
            seq: 3,
            item: assistant("i2", &t1, "turn 1 reply"),
        },
        ContextLogEntry::Item {
            seq: 5,
            item: user("i3", &t2, "turn 2 user"),
        },
        ContextLogEntry::Item {
            seq: 6,
            item: assistant("i4", &t2, "turn 2 reply"),
        },
        ContextLogEntry::Item {
            seq: 7,
            item: Item::Compaction {
                item_id: ItemId::from("c1"),
                turn_id: t2.clone(),
                summary: "summary covering t1 and t2".to_string(),
                covers_until_seq: 6,
                tokens_before: 1000,
                tokens_after: 100,
            },
        },
        ContextLogEntry::Item {
            seq: 9,
            item: user("i5", &t3, "turn 3 user"),
        },
        ContextLogEntry::Item {
            seq: 10,
            item: assistant("i6", &t3, "turn 3 reply"),
        },
        // First rewind: back to end of turn 2 (seq 7). Turn 3 (seq 9, 10) dropped.
        ContextLogEntry::Rewound {
            seq: 11,
            cutoff_seq: 7,
        },
        // Continue with turn 4 after the first rewind.
        ContextLogEntry::Item {
            seq: 12,
            item: user("i7", &t4, "turn 4 user"),
        },
        ContextLogEntry::Item {
            seq: 13,
            item: assistant("i8", &t4, "turn 4 reply"),
        },
        // Second rewind: back to end of turn 1 (seq 3).
        // Compaction (covers_until_seq = 6 > 3) must be discarded, and items > 3
        // (including turn 2 and turn 4) must be dropped; turn 3 cannot resurrect.
        ContextLogEntry::Rewound {
            seq: 14,
            cutoff_seq: 3,
        },
    ];

    // Check intermediate replay after first rewind + turn 4.
    let mid = replay_context(&entries[..10]);
    assert!(mid.compaction.is_some());
    let mid_seqs: Vec<u64> = mid.items.iter().map(|(seq, _)| *seq).collect();
    assert_eq!(mid_seqs, vec![2, 3, 5, 6, 7, 12, 13]);

    // Check final replay after second rewind.
    let (compaction, messages) = build_messages_from_log(&*fixture.workspace, &entries);
    assert!(
        compaction.is_none(),
        "compaction covering rewound items must be discarded"
    );
    assert_eq!(messages.len(), 2);
    let rendered = format!("{messages:?}");
    assert!(rendered.contains("turn 1 user"));
    assert!(rendered.contains("turn 1 reply"));
    assert!(!rendered.contains("turn 2"));
    assert!(!rendered.contains("turn 3"));
    assert!(!rendered.contains("turn 4"));
}

#[tokio::test]
async fn session_rewind_continue_rewind_again_and_reload_rebuilds_exact_messages() {
    let fixture = fixture(&[("note.txt", "hello\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();

    // Turn 1
    gateway.push(text_reply("reply-1"));
    let t1 = session.prompt(text("prompt-1"), None).await.expect("p1");
    assert_eq!(
        session
            .run_turn(&t1, Arc::new(gateway.clone()))
            .await
            .expect("r1")
            .state,
        TurnState::Completed
    );
    let end_t1_seq = session.current_seq();

    // Turn 2
    gateway.push(text_reply("reply-2"));
    let t2 = session.prompt(text("prompt-2"), None).await.expect("p2");
    assert_eq!(
        session
            .run_turn(&t2, Arc::new(gateway.clone()))
            .await
            .expect("r2")
            .state,
        TurnState::Completed
    );

    // Turn 3 + Turn 4 (so `plan_compaction`'s 2-turn verbatim tail leaves Turn 1 & Turn 2 covered).
    gateway.push(text_reply("reply-3"));
    let t3 = session.prompt(text("prompt-3"), None).await.expect("p3");
    assert_eq!(
        session
            .run_turn(&t3, Arc::new(gateway.clone()))
            .await
            .expect("r3")
            .state,
        TurnState::Completed
    );
    let end_t3_seq = session.current_seq();

    gateway.push(text_reply("reply-4"));
    let t4 = session.prompt(text("prompt-4"), None).await.expect("p4");
    assert_eq!(
        session
            .run_turn(&t4, Arc::new(gateway.clone()))
            .await
            .expect("r4")
            .state,
        TurnState::Completed
    );

    // Compact covering Turn 1 + Turn 2 (while Turn 3 + Turn 4 stay verbatim).
    gateway.push(text_reply("SUMMARY-T1-T2"));
    let compaction = session
        .compact_now(Arc::new(gateway.clone()))
        .await
        .expect("compact")
        .expect("compaction");
    assert!(
        compaction.covers_until_seq > end_t1_seq,
        "expected compaction covers_until_seq ({}) > end_t1_seq ({end_t1_seq})",
        compaction.covers_until_seq
    );

    // Rewind 1: back to end of Turn 3 (drops Turn 4, keeps compaction covering T1..T2).
    session
        .record_rewound("cp-t3", RewindScope::Conversation, Some(end_t3_seq), None)
        .await
        .expect("rewind 1");
    assert!(
        session.compaction().expect("comp1").is_some(),
        "compaction covering only T1..T2 stays valid when rewinding to T3"
    );

    // Continue with Turn 5.
    gateway.push(text_reply("reply-5"));
    let t5 = session.prompt(text("prompt-5"), None).await.expect("p5");
    assert_eq!(
        session
            .run_turn(&t5, Arc::new(gateway.clone()))
            .await
            .expect("r5")
            .state,
        TurnState::Completed
    );
    let req_t5 = gateway.requests().last().cloned().expect("req t5");
    let req_t5_text = request_text(&req_t5);
    assert!(req_t5_text.contains("prompt-5"), "{req_t5_text}");
    assert!(req_t5.system.contains("SUMMARY-T1-T2"), "{}", req_t5.system);
    assert!(!req_t5_text.contains("prompt-4"), "{req_t5_text}");
    assert!(!req_t5_text.contains("reply-4"), "{req_t5_text}");

    // Rewind 2: back to end of Turn 1 (earlier than compaction's covers_until_seq).
    session
        .record_rewound("cp-t1", RewindScope::Conversation, Some(end_t1_seq), None)
        .await
        .expect("rewind 2");

    assert!(
        session.compaction().expect("comp").is_none(),
        "compaction covering rewound items must be dropped"
    );
    let items = session.items().expect("items");
    let msgs = build_messages(
        &*fixture.workspace,
        &items,
        session.compaction().expect("c").as_ref(),
    );
    assert_eq!(
        msgs.len(),
        2,
        "expected only turn 1 user + assistant: {msgs:?}"
    );
    let summary_text = format!("{msgs:?}");
    assert!(summary_text.contains("prompt-1"));
    assert!(summary_text.contains("reply-1"));
    assert!(!summary_text.contains("prompt-2"));
    assert!(!summary_text.contains("prompt-3"));
    assert!(!summary_text.contains("prompt-5"));

    // Flush, close, and reload from log: rebuilt messages must match identically.
    session.flush().await.expect("flush");
    session.close().await.expect("close");
    drop(session);

    let reloaded = Session::load(SessionLoadParams {
        services: services(),
        log_path: fixture.log_path.clone(),
        workspace: fixture.workspace.clone(),
        sink: Arc::new(windagent_agent_api::sink::MemorySink::new()),
        workspace_sink: Arc::new(windagent_agent_api::sink::MemoryWorkspaceSink::new()),
    })
    .await
    .expect("reload");

    assert!(reloaded.compaction().expect("comp").is_none());
    let reloaded_items = reloaded.items().expect("reloaded items");
    let reloaded_msgs = build_messages(&*fixture.workspace, &reloaded_items, None);
    assert_eq!(reloaded_msgs, msgs);
    let _ = CancellationToken::new();
}

#[tokio::test]
async fn checkpoint_service_captures_readonly_turns_and_starts_before_first_mutating_tool() {
    let fixture = fixture(&[("a.txt", "v1\n")]);
    let (session, sink) = new_session(&fixture, "mock-1").await;
    let service = Arc::new(RecordingCheckpointService::default());
    session.set_checkpoint_service(service.clone());

    let gateway = ScriptedGateway::new();
    // Turn 1: read-only tools still get start and end snapshots.
    gateway.push(tool_calls(&[("read_file", json!({"path": "a.txt"}))]));
    gateway.push(text_reply("read done"));
    let t1 = session.prompt(text("read"), None).await.expect("p1");
    assert_eq!(
        session
            .run_turn(&t1, Arc::new(gateway.clone()))
            .await
            .expect("r1")
            .state,
        TurnState::Completed
    );
    let t1_boundary = session.turn(&t1).expect("read turn").expect("turn record");

    // Turn 2: two edit tools in the same turn -> 1 turn_start before first edit, 1 turn_end at end.
    gateway.push(tool_calls(&[(
        "write_file",
        json!({"path": "b.txt", "content": "one\n"}),
    )]));
    gateway.push(tool_calls(&[(
        "write_file",
        json!({"path": "c.txt", "content": "two\n"}),
    )]));
    gateway.push(text_reply("edits done"));
    let t2 = session.prompt(text("write"), None).await.expect("p2");
    assert_eq!(
        session
            .run_turn(&t2, Arc::new(gateway.clone()))
            .await
            .expect("r2")
            .state,
        TurnState::Completed
    );

    assert!(
        wait_for(Duration::from_secs(5), || {
            sink.updates().iter().any(|event| {
                matches!(
                    &event.update,
                    SessionUpdate::CheckpointCreated { turn_id, kind: CheckpointKind::TurnEnd, .. }
                        if turn_id == &t2
                )
            })
        })
        .await
    );
    let t2_boundary = session.turn(&t2).expect("edit turn").expect("turn record");
    assert_eq!(
        service.calls(),
        vec![
            ("turn_start", t1.clone(), t1_boundary.started_seq),
            ("turn_end", t1, t1_boundary.ended_seq.expect("end seq")),
            ("turn_start", t2.clone(), t2_boundary.started_seq),
            ("turn_end", t2, t2_boundary.ended_seq.expect("end seq")),
        ]
    );
}

#[tokio::test]
async fn blocked_turn_end_checkpoint_does_not_hold_session_open() {
    let fixture = fixture(&[("a.txt", "v1\n")]);
    let (session, sink) = new_session(&fixture, "mock-1").await;
    let service = Arc::new(RecordingCheckpointService::default());
    session.set_checkpoint_service(service.clone());
    let gateway = ScriptedGateway::new();
    gateway.push(text_reply("done"));
    let t1 = session
        .prompt(text("read only"), None)
        .await
        .expect("prompt");
    assert!(wait_for(Duration::from_secs(5), || service.calls().len() == 1).await);
    let lock = service.workspace_lock.lock().await;
    tokio::time::timeout(
        Duration::from_secs(2),
        session.run_turn(&t1, Arc::new(gateway)),
    )
    .await
    .expect("completion does not wait for capture")
    .expect("turn");
    tokio::time::timeout(Duration::from_secs(2), service.end_entered.notified())
        .await
        .expect("end is blocked on the checkpoint lock");
    assert!(sink.updates().iter().any(|event| matches!(
        &event.update, SessionUpdate::TurnCompleted { turn_id, .. } if turn_id == &t1
    )));
    assert_eq!(session.active_turn().expect("active turn"), None);
    let t2 = session
        .prompt(text("next prompt"), None)
        .await
        .expect("session accepts another prompt");
    assert_ne!(t1, t2);
    let gateway = Arc::new(ScriptedGateway::new());
    gateway.stall();
    let run_t2 = {
        let gateway = gateway.clone();
        let session = session.clone();
        let t2 = t2.clone();
        tokio::spawn(async move { session.run_turn(&t2, gateway).await })
    };
    assert!(
        wait_for(Duration::from_secs(2), || !gateway.requests().is_empty()).await,
        "a pending start checkpoint cannot delay the first model call"
    );

    session
        .interrupt_for_shutdown(Some(&t2))
        .await
        .expect("shutdown");
    drop(lock);
    let outcome = run_t2.await.expect("turn task").expect("interrupted");
    assert_eq!(outcome.state, TurnState::Interrupted);
    assert_eq!(service.calls().len(), 1, "shutdown stops queued captures");
}

#[derive(Default)]
struct PausedSummary {
    requested: Notify,
    respond: Arc<Notify>,
}

impl ModelGateway for PausedSummary {
    fn stream(
        &self,
        _request: ModelRequest,
        _cancel: CancellationToken,
    ) -> impl futures_util::Stream<Item = Result<ModelEvent, GatewayError>> + Send + 'static {
        self.requested.notify_one();
        let respond = self.respond.clone();
        stream::once(async move {
            respond.notified().await;
            stream::iter(text_reply("stale summary"))
        })
        .flatten()
    }
}

#[tokio::test]
async fn late_prepared_summary_is_rejected_after_rewind() {
    let fixture = fixture(&[]);
    let (session, _) = new_session(&fixture, "mock-1").await;
    let gateway = Arc::new(ScriptedGateway::new());
    let mut cutoff = 0;
    for i in 1..=4 {
        gateway.push(text_reply(&format!("reply {i}")));
        let turn = session
            .prompt(text(&format!("prompt {i}")), None)
            .await
            .expect("prompt");
        session
            .run_turn(&turn, gateway.clone())
            .await
            .expect("turn");
        if i == 1 {
            cutoff = session.current_seq();
        }
    }
    let paused = Arc::new(PausedSummary::default());
    let job = {
        let paused = paused.clone();
        let session = session.clone();
        tokio::spawn(async move {
            session
                .prepare_summary_now(paused, CancellationToken::new())
                .await
        })
    };
    tokio::time::timeout(Duration::from_secs(5), paused.requested.notified())
        .await
        .expect("summary in flight");
    session
        .record_rewound("cp-1", RewindScope::Conversation, Some(cutoff), None)
        .await
        .expect("rewind");
    paused.respond.notify_one();
    assert!(
        job.await
            .expect("prepare task")
            .expect("prepare result")
            .is_none()
    );

    for i in 5..=7 {
        gateway.push(text_reply(&format!("reply {i}")));
        let turn = session
            .prompt(text(&format!("prompt {i}")), None)
            .await
            .expect("prompt");
        session
            .run_turn(&turn, gateway.clone())
            .await
            .expect("turn");
    }
    gateway.push(text_reply("fresh summary"));
    let fresh = session
        .prepare_summary_now(gateway, CancellationToken::new())
        .await
        .expect("prepare after rewind")
        .expect("fresh preparation");
    assert_eq!(fresh.summary, "fresh summary");
    assert!(fresh.covers_until_seq > cutoff);
}
