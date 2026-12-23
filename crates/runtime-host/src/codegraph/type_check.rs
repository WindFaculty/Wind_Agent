//! `rust-analyzer scip`, on demand: minutes of work and gigabytes of memory.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::OwnedSemaphorePermit;
use windagent_protocol::v3::GraphSemanticState;

use super::WorkspaceIndex;
use super::cache::{self, TypeCheck};
use crate::supervisor::{
    ManagedEnv, ProcessKey, ProcessSupervisor, ShortLivedSpec, ShortLivedStatus,
};

const TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// A check of this repository peaked at 5.2 GB.
pub(super) const MIN_FREE_MEMORY_BYTES: u64 = 8 * 1024 * 1024 * 1024;

/// `None` when it cannot be read.
pub(super) fn free_memory_bytes() -> Option<u64> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        // SAFETY: a zeroed MEMORYSTATUSEX is valid; `dwLength` is set before
        // the synchronous call fills it.
        unsafe {
            let mut status: MEMORYSTATUSEX = std::mem::zeroed();
            status.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
            (GlobalMemoryStatusEx(&mut status) != 0).then_some(status.ullAvailPhys)
        }
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Runs the check in the background and hands the result to the index.
pub(super) fn start(
    index: Arc<WorkspaceIndex>,
    supervisor: Arc<ProcessSupervisor>,
    program: PathBuf,
    permit: OwnedSemaphorePermit,
) {
    index.set_semantic(GraphSemanticState::Running, None, None);
    let cancel = index.cancel_token();
    tokio::spawn(async move {
        let _permit = permit;
        let hashes = index.hashes().await;
        let directory = index.cache_dir().to_path_buf();
        let build_dir = directory.join("target");
        let output = directory.join("index.scip");
        let root = index.workspace().display_root().to_path_buf();
        let key = ProcessKey::Lsp {
            workspace_id: index.workspace().id().as_str().to_string(),
            language: "codegraph-scip".to_string(),
        };
        let spec = ShortLivedSpec::lsp_probe(
            key,
            program.to_string_lossy(),
            arguments(&root, &output),
            TIMEOUT,
        )
        // Its own build folder, so the user's `target/` is never locked.
        .with_env(ManagedEnv::new().plain("CARGO_TARGET_DIR", build_dir.to_string_lossy()))
        .with_cwd(root)
        .with_cancel(cancel);

        let result = async {
            std::fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
            let run = supervisor
                .run_short_lived(spec)
                .await
                .map_err(|e| e.to_string())?;
            match run.status {
                ShortLivedStatus::Exited { code: 0 } => {}
                ShortLivedStatus::Exited { code } => {
                    return Err(format!("rust-analyzer exited with code {code}"));
                }
                ShortLivedStatus::TimedOut => return Err("rust-analyzer timed out".into()),
                ShortLivedStatus::Cancelled => return Err("the type check was cancelled".into()),
            }
            tokio::task::spawn_blocking(move || {
                let bytes = std::fs::read(&output).map_err(|e| e.to_string())?;
                // The hashes taken before the run: a file changed since then
                // must not look like the one that was checked.
                let decoded = windagent_codegraph::semantic::decode_scip(&bytes, |path| {
                    hashes.get(path).cloned()
                })
                .map_err(|e| e.to_string())?;
                let _ = std::fs::remove_file(&output);
                let check = TypeCheck {
                    index: decoded,
                    hashes,
                };
                // Without the cache the result still serves this run.
                let _ = cache::save(&directory, &check);
                Ok(check)
            })
            .await
            .map_err(|_| "reading the type check result failed".to_string())?
        }
        .await;

        // About a gigabyte that only the run above needed.
        let _ = tokio::task::spawn_blocking(move || std::fs::remove_dir_all(build_dir)).await;

        match result {
            Ok(check) => index.set_semantic(GraphSemanticState::Ready, Some(check), None),
            Err(message) => index.set_semantic(GraphSemanticState::Failed, None, Some(message)),
        }
    });
}

fn arguments(root: &Path, output: &Path) -> Vec<String> {
    vec![
        "scip".into(),
        root.to_string_lossy().into_owned(),
        "--output".into(),
        output.to_string_lossy().into_owned(),
    ]
}
