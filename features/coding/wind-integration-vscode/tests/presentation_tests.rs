//! FX06-W2: presentation worktree isolation and step rehearsal, exercised
//! through the public `presentation` surface only.
//!
//! 1. `test_worktree_isolation_prep_vs_presentation` — drafted source changes
//!    stay in the preparation worktree until an explicit controlled sync;
//! 2. `test_step_rehearsal_animated_typing_and_hash_verification` — a
//!    multi-step incremental typing rehearsal verifies the SHA-256 buffer hash
//!    after every step;
//! 3. `test_step_rehearsal_aborts_on_hash_mismatch` — buffer drift halts the
//!    rehearsal immediately with `PresentationError::HashMismatch`;
//! 4. `test_external_user_edit_aborts_rehearsal` — a user edit during rehearsal
//!    raises `BufferConflict` and no further step is applied.

use wind_integration_vscode::{
    sha256_hex, FixtureVscodeBridge, Position, PresentationError, PresentationWorktree, Range,
    RehearsalRunner, RehearsalStep, VscodeBridge,
};

const MAIN_RS: &str = "fn main() {\n    println!(\"wind\");\n}\n";

/// Insert `chunk` at the end of the first line, matching the fixture's
/// insertion semantics for a zero-width range.
fn insert_end_of_first_line(content: &str, chunk: &str) -> String {
    match content.find('\n') {
        Some(index) => format!("{}{}{}", &content[..index], chunk, &content[index..]),
        None => format!("{content}{chunk}"),
    }
}

/// A zero-width insertion range at the end of the first line.
fn end_of_first_line_range(content: &str) -> Range {
    let column = match content.find('\n') {
        Some(index) => content[..index].chars().count(),
        None => content.chars().count(),
    } as u32;
    Range::new(Position::new(0, column), Position::new(0, column))
}

/// Build animated-typing steps that append each chunk to the first line of
/// `initial`, returning the steps and the final expected buffer content.
fn animated_steps(initial: &str, chunks: &[&str]) -> (Vec<RehearsalStep>, String) {
    let mut content = initial.to_string();
    let mut steps = Vec::new();
    for (index, chunk) in chunks.iter().enumerate() {
        let range = end_of_first_line_range(&content);
        content = insert_end_of_first_line(&content, chunk);
        steps.push(RehearsalStep::new(
            format!("step-{}", index + 1),
            "src/main.rs",
            range,
            *chunk,
            sha256_hex(&content),
        ));
    }
    (steps, content)
}

#[test]
fn test_worktree_isolation_prep_vs_presentation() {
    let mut worktree = PresentationWorktree::new("D:/prep", "D:/presentation");

    // Drafting into the preparation worktree does not create anything on the
    // presentation side.
    worktree.stage("src/main.rs", "fn main() {}\n");
    assert_eq!(worktree.presentation_content("src/main.rs"), None);
    assert_eq!(
        worktree.source_content("src/main.rs"),
        Some("fn main() {}\n")
    );
    assert!(!worktree.is_synced("src/main.rs"));

    // The presentation worktree holds its own, older copy.
    worktree.write_presentation("src/main.rs", "fn main() { old }\n");
    assert_eq!(
        worktree.presentation_hash("src/main.rs"),
        Some(sha256_hex("fn main() { old }\n"))
    );

    // Further drafting is isolated: the presentation copy is unchanged.
    worktree.stage("src/main.rs", "fn main() { new }\n");
    assert_eq!(
        worktree.presentation_content("src/main.rs"),
        Some("fn main() { old }\n")
    );
    assert!(!worktree.is_synced("src/main.rs"));

    // Only the controlled sync publishes the prepared change.
    assert!(worktree.sync("src/main.rs"));
    assert_eq!(
        worktree.presentation_content("src/main.rs"),
        Some("fn main() { new }\n")
    );
    assert_eq!(
        worktree.presentation_hash("src/main.rs"),
        Some(sha256_hex("fn main() { new }\n"))
    );
    assert!(worktree.is_synced("src/main.rs"));

    // Syncing an unprepared path is a no-op, never a destructive write.
    assert!(!worktree.sync("src/missing.rs"));
    assert_eq!(worktree.presentation_content("src/missing.rs"), None);
}

#[test]
fn test_step_rehearsal_animated_typing_and_hash_verification() {
    let mut bridge = FixtureVscodeBridge::seed("D:/presentation");
    assert_eq!(
        bridge.open_file("src/main.rs").unwrap().content_hash,
        sha256_hex(MAIN_RS)
    );

    let chunks = ["//", " Wind", "Agent", " demo"];
    let (steps, expected_final) = animated_steps(MAIN_RS, &chunks);

    let mut runner = RehearsalRunner::new(steps.clone());
    let progress = runner.run(&mut bridge).unwrap().to_vec();

    assert_eq!(progress.len(), chunks.len());
    for (record, step) in progress.iter().zip(steps.iter()) {
        assert_eq!(record.step_id, step.step_id);
        assert_eq!(record.buffer_hash, step.expected_hash);
        step.verify_hash(&record.buffer_hash).unwrap();
    }
    // Each applied step advanced the document revision exactly once.
    assert_eq!(
        progress
            .iter()
            .map(|record| record.document_version)
            .collect::<Vec<_>>(),
        (2..=1 + chunks.len() as u64).collect::<Vec<_>>()
    );

    let final_state = bridge.buffer_state("src/main.rs").unwrap();
    assert_eq!(final_state.content_hash, sha256_hex(&expected_final));
    steps
        .last()
        .unwrap()
        .verify_content(&expected_final)
        .unwrap();

    assert!(runner.completed());
    assert!(!runner.is_halted());

    // A buffer that drifts away from the target fails verification.
    assert!(matches!(
        steps.last().unwrap().verify_content("drifted"),
        Err(PresentationError::HashMismatch { .. })
    ));
}

#[test]
fn test_step_rehearsal_aborts_on_hash_mismatch() {
    let mut bridge = FixtureVscodeBridge::seed("D:/presentation");
    let (mut steps, _final) = animated_steps(MAIN_RS, &["//", " Wind"]);

    // Simulate unexpected buffer drift: the second step claims a hash the real
    // buffer will never produce.
    let drifted = format!("{MAIN_RS}// drifted");
    steps[1].expected_hash = sha256_hex(&drifted);

    let mut runner = RehearsalRunner::new(steps);
    let error = runner.run(&mut bridge).unwrap_err();
    match error {
        PresentationError::HashMismatch { expected, actual } => {
            assert_eq!(expected, sha256_hex(&drifted));
            assert_eq!(
                actual,
                sha256_hex("fn main() {// Wind\n    println!(\"wind\");\n}\n")
            );
        }
        other => panic!("expected a hash mismatch, got {other:?}"),
    }

    // Only the first step ran; the rehearsal halted immediately.
    assert_eq!(runner.progress().len(), 1);
    assert!(runner.is_halted());
    assert!(!runner.completed());

    // The halt is sticky: re-running resumes nothing.
    assert!(matches!(
        runner.run(&mut bridge),
        Err(PresentationError::HashMismatch { .. })
    ));
    assert_eq!(runner.progress().len(), 1);
}

#[test]
fn test_external_user_edit_aborts_rehearsal() {
    let mut bridge = FixtureVscodeBridge::seed("D:/presentation");
    let (steps, _final) = animated_steps(MAIN_RS, &["//", " Wind"]);

    let mut runner = RehearsalRunner::new(steps);
    assert!(runner.advance(&mut bridge).unwrap());
    assert_eq!(runner.progress().len(), 1);

    // The user types into the buffer while the rehearsal is in progress.
    bridge
        .simulate_user_edit("src/main.rs", "// user took over\n")
        .unwrap();

    let error = runner.advance(&mut bridge).unwrap_err();
    assert_eq!(error, PresentationError::BufferConflict);
    assert_eq!(runner.progress().len(), 1);
    assert!(runner.is_halted());

    // The dirty buffer is never overwritten and no further step is applied.
    let applied_before = bridge.applied_edits();
    assert_eq!(
        runner.advance(&mut bridge).unwrap_err(),
        PresentationError::BufferConflict
    );
    assert_eq!(bridge.applied_edits(), applied_before);
    assert_eq!(
        bridge.buffer_state("src/main.rs").unwrap().content_hash,
        sha256_hex("// user took over\n")
    );
}
