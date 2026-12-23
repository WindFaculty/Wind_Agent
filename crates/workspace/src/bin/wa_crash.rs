//! Crash-test helper: commits four edits and exits(99) at a requested stage.
//!
//! Usage: `wa-crash <profile-root> <workspace-root> <stage>` where stage is one
//! of `after-temps`, `after-journal`, `after-first-replace`, `after-all-replaces`.

use std::path::PathBuf;
use std::process::exit;

use windagent_store::paths::ProfileRoot;
use windagent_workspace::{
    ChangeSetDraft, CommitStage, Edit, ReadResult, WorkspaceRegistry, read_text, resolve,
};
use windagent_workspace_api::ChangeSource;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 4 {
        eprintln!("usage: wa-crash <profile-root> <workspace-root> <stage>");
        exit(2);
    }
    let profile = ProfileRoot::new(PathBuf::from(&args[1]));
    let workspace_root = PathBuf::from(&args[2]);
    let stage = args[3].clone();

    let registry = WorkspaceRegistry::new(profile);
    let workspace = registry.open(&workspace_root).expect("open workspace");
    let mut draft = ChangeSetDraft::new(workspace.clone()).source(ChangeSource::Agent);
    for index in 0..4 {
        let path = format!("f{index}.txt");
        let resolved = resolve(&workspace, &path, None).expect("resolve seed file");
        let read = read_text(&workspace, &resolved).expect("read seed file");
        let version = match read {
            ReadResult::Text(text) => text.version,
            ReadResult::Binary(binary) => binary.version,
        };
        draft = draft
            .update(
                &path,
                &version,
                Edit::StrReplace {
                    old: "original".to_string(),
                    new: "child-modified".to_string(),
                    replace_all: true,
                },
            )
            .expect("compile update");
    }
    let changeset = draft.build().expect("build ChangeSet");

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    runtime.block_on(async {
        let result = workspace
            .commit_with_hook(changeset, &mut |current| {
                let crash = matches!(
                    (current, stage.as_str()),
                    (CommitStage::TempsWritten, "after-temps")
                        | (CommitStage::JournalWritten, "after-journal")
                        | (CommitStage::StepApplied(0), "after-first-replace")
                        | (CommitStage::AllApplied, "after-all-replaces")
                );
                if crash {
                    println!("exiting(99) at stage {current:?}");
                    exit(99);
                }
            })
            .await;
        eprintln!("expected to crash, but commit returned: {result:?}");
        exit(1);
    });
}
