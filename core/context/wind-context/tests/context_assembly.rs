//! P08 context evidence: instructions, history and budget assemble into one
//! canonical message list; provenance and truncation stay deterministic.

use wind_context::{
    build_context, AgentPhase, ContextBuildRequest, ContextError, ContextLimits, EvidenceSet,
    HistoryMessage, InstructionScope, InstructionSet, TruncationStrategy,
};
use wind_model::domain::{ChatRole, ContentBlock};

fn system_instructions() -> InstructionSet {
    let mut instructions = InstructionSet::new();
    instructions
        .push(
            InstructionScope::Product,
            "You are WindAgent.",
            Some("product:v1".to_string()),
        )
        .unwrap();
    instructions
        .push(
            InstructionScope::Workspace,
            "Respect the workspace.",
            Some("workspace:k45".to_string()),
        )
        .unwrap();
    instructions
}

fn user_message(text: &str) -> HistoryMessage {
    HistoryMessage {
        role: ChatRole::User,
        blocks: vec![ContentBlock::Text {
            text: text.to_string(),
        }],
    }
}

fn limits(context_limit: u64, reserved: u64, safety: u64) -> ContextLimits {
    ContextLimits {
        context_limit: Some(context_limit),
        reserved_output_tokens: reserved,
        safety_reserve_tokens: safety,
        max_input_tokens: None,
    }
}

#[test]
fn instructions_history_and_input_assemble_in_order() {
    let built = build_context(ContextBuildRequest {
        task: None,
        agent_state: AgentPhase::Understand,
        instructions: system_instructions(),
        history: vec![user_message("first"), user_message("second")],
        working_set: None,
        pack: None,
        evidence: EvidenceSet::new(),
        current_input: "Now do the thing".to_string(),
        limits: limits(1_000, 100, 100),
        strategy: TruncationStrategy::Reject,
    })
    .unwrap();

    assert_eq!(built.messages.len(), 4, "system + 2 history + input");
    assert_eq!(built.messages[0].role, ChatRole::System);
    assert_eq!(built.messages[1].role, ChatRole::User);
    assert_eq!(built.messages[3].role, ChatRole::User);
    match &built.messages[0].blocks[0] {
        ContentBlock::Text { text } => {
            assert_eq!(text, "You are WindAgent.\n\nRespect the workspace.");
        }
        other => panic!("system message must be text, got {other:?}"),
    }
    match &built.messages[3].blocks[0] {
        ContentBlock::Text { text } => assert_eq!(text, "Now do the thing"),
        other => panic!("input message must be text, got {other:?}"),
    }
    assert!(!built.truncated);
}

#[test]
fn instruction_provenance_is_preserved_inside_the_capability() {
    let instructions = system_instructions();
    let refs: Vec<Option<&str>> = instructions
        .sources()
        .iter()
        .map(|source| source.source_ref.as_deref())
        .collect();
    assert_eq!(refs, vec![Some("product:v1"), Some("workspace:k45")]);
    assert_eq!(
        instructions
            .sources()
            .iter()
            .map(|source| source.scope)
            .collect::<Vec<_>>(),
        vec![InstructionScope::Product, InstructionScope::Workspace]
    );
}

#[test]
fn drop_oldest_history_keeps_the_newest_context() {
    let long = |text: &str| user_message(&text.repeat(200));
    let built = build_context(ContextBuildRequest {
        task: None,
        agent_state: AgentPhase::Understand,
        instructions: system_instructions(),
        history: vec![long("a"), long("b"), long("c")],
        working_set: None,
        pack: None,
        evidence: EvidenceSet::new(),
        current_input: "q".to_string(),
        limits: limits(150, 40, 10),
        strategy: TruncationStrategy::DropOldestHistory,
    })
    .unwrap();

    assert_eq!(built.dropped_history, 2);
    assert!(built.truncated);
    let history: Vec<&str> = built.messages[1..built.messages.len() - 1]
        .iter()
        .map(|message| match &message.blocks[0] {
            ContentBlock::Text { text } => text.as_str(),
            other => panic!("history must be text, got {other:?}"),
        })
        .collect();
    let expected = "c".repeat(200);
    assert_eq!(history, vec![expected.as_str()]);
}

#[test]
fn current_input_is_never_dropped_even_under_drop_oldest_history() {
    let history = vec![user_message(&"a".repeat(400))];
    let error = build_context(ContextBuildRequest {
        task: None,
        agent_state: AgentPhase::Understand,
        instructions: system_instructions(),
        history,
        working_set: None,
        pack: None,
        evidence: EvidenceSet::new(),
        current_input: "x".repeat(400),
        limits: ContextLimits {
            context_limit: Some(20),
            reserved_output_tokens: 10,
            safety_reserve_tokens: 5,
            max_input_tokens: None,
        },
        strategy: TruncationStrategy::DropOldestHistory,
    })
    .unwrap_err();
    assert!(
        matches!(error, ContextError::BudgetExceeded { .. }),
        "the input is never truncated: {error:?}"
    );
}
