mod common;

use std::time::Instant;

use common::fixture;
use windagent_workspace::{ChangeSetDraft, Edit, GrepOptions, grep, list_tree};

/// TC-M1-016: 10,000-file fixture. Run with
/// `cargo test -p windagent-workspace --release --test perf -- --ignored --nocapture`.
#[test]
#[ignore = "performance test; run with --ignored --release"]
fn tc_m1_016_tree_grep_and_commit_meet_their_budgets() {
    const DIRS: usize = 100;
    const FILES: usize = 100;
    let fixture = fixture();
    for dir in 0..DIRS {
        for file in 0..FILES {
            fixture.write(
                &format!("d{dir:03}/f{file:03}.txt"),
                format!("line one of {dir}/{file}\nneedle {dir}/{file}\nlast line\n"),
            );
        }
    }

    let started = Instant::now();
    let root = fixture.resolve("");
    let tree = list_tree(&fixture.workspace, &root, 3, false).expect("list tree");
    let tree_ms = started.elapsed().as_secs_f64() * 1000.0;
    assert!(
        tree.len() >= DIRS * FILES,
        "tree only had {} entries",
        tree.len()
    );

    let started = Instant::now();
    let result = grep(
        &fixture.workspace,
        &GrepOptions {
            pattern: "needle",
            glob: None,
            case_insensitive: false,
            max_results: 50,
            include_secret: false,
            path_prefix: None,
        },
    )
    .expect("grep");
    let grep_ms = started.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(result.matches.len(), 50);

    let mut draft = ChangeSetDraft::new(fixture.workspace.clone());
    for file in 0..5 {
        let path = format!("d000/f{file:03}.txt");
        let base = fixture.read_text(&path).version;
        draft = draft
            .update(&path, &base, Edit::Text(format!("rewritten {file}\n")))
            .expect("compile update");
    }
    let changeset = draft.build().expect("build");
    let started = Instant::now();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime
        .block_on(fixture.workspace.commit(changeset))
        .expect("commit");
    let commit_ms = started.elapsed().as_secs_f64() * 1000.0;

    println!(
        "TC-M1-016 files={} tree_ms={tree_ms:.1} grep_ms={grep_ms:.1} commit_5_files_ms={commit_ms:.1}",
        DIRS * FILES
    );
    assert!(tree_ms < 1000.0, "tree took {tree_ms:.1} ms");
    assert!(grep_ms < 2000.0, "grep took {grep_ms:.1} ms");
    assert!(commit_ms < 500.0, "commit took {commit_ms:.1} ms");
}
