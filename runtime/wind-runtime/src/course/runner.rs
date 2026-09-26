//! Isolated worktree materialization and real command execution (WP07).
//!
//! Prepare and rehearsal run against a throwaway directory that is *not* the
//! user's working tree: [`materialize`] writes the code snapshot under a safe
//! root, refusing absolute paths and `..` escapes, and [`run_command`] executes
//! the chapter's real test with that directory as the working directory.

use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use crate::course::error::CourseError;
use crate::course::schema::CodeFile;

/// The observable outcome of one test command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutcome {
    pub command: String,
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub elapsed_ms: u64,
}

impl CommandOutcome {
    pub fn succeeded(&self) -> bool {
        self.exit_code == 0
    }
}

/// Join `rel` under `root`, rejecting escapes.
fn safe_join(root: &Path, rel: &str) -> Result<PathBuf, CourseError> {
    let normalized = rel.replace('\\', "/");
    let candidate = Path::new(&normalized);
    if candidate.is_absolute() {
        return Err(CourseError::Invalid(format!(
            "snapshot path {rel:?} must be relative"
        )));
    }
    let mut out = root.to_path_buf();
    for component in candidate.components() {
        match component {
            Component::Normal(part) => out.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(CourseError::Invalid(format!(
                    "snapshot path {rel:?} escapes the worktree"
                )));
            }
        }
    }
    Ok(out)
}

/// Write a code snapshot into an isolated directory, creating parents.
pub fn materialize(root: &Path, files: &[CodeFile]) -> Result<Vec<PathBuf>, CourseError> {
    std::fs::create_dir_all(root).map_err(|error| CourseError::io(root, error))?;
    let mut written = Vec::new();
    for file in files {
        let target = safe_join(root, &file.path)?;
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|error| CourseError::io(parent, error))?;
        }
        std::fs::write(&target, file.content.as_bytes())
            .map_err(|error| CourseError::io(&target, error))?;
        written.push(target);
    }
    Ok(written)
}

/// Run a real command in `cwd` through the platform shell.
///
/// The command is written to a throwaway script and executed from there: a
/// shell string that itself contains quotes (a PowerShell `-Command`) survives
/// intact, unlike a doubly-quoted `cmd /C "<string>"` invocation.
pub fn run_command(command: &str, cwd: &Path) -> Result<CommandOutcome, CourseError> {
    let started = Instant::now();
    #[cfg(windows)]
    let output = {
        let script = cwd.join("__wind_chapter_test.cmd");
        let contents = format!("@echo off\r\n{command}\r\n");
        std::fs::write(&script, contents).map_err(|error| CourseError::io(&script, error))?;
        let mut process = Command::new("cmd");
        process.arg("/C").arg(&script);
        let result = process
            .current_dir(cwd)
            .output()
            .map_err(|error| CourseError::Command(error.to_string()));
        let _ = std::fs::remove_file(&script);
        result?
    };
    #[cfg(not(windows))]
    let output = {
        let script = cwd.join("__wind_chapter_test.sh");
        let contents = format!("#!/bin/sh\n{command}\n");
        std::fs::write(&script, contents).map_err(|error| CourseError::io(&script, error))?;
        let mut process = Command::new("sh");
        process.arg(&script);
        let result = process
            .current_dir(cwd)
            .output()
            .map_err(|error| CourseError::Command(error.to_string()));
        let _ = std::fs::remove_file(&script);
        result?
    };
    Ok(CommandOutcome {
        command: command.to_string(),
        exit_code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).trim().to_string(),
        stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        elapsed_ms: started.elapsed().as_millis() as u64,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_paths_cannot_escape_the_worktree() {
        let root = Path::new("D:/sandbox");
        assert!(safe_join(root, "src/main.rs").is_ok());
        assert!(safe_join(root, "../secret.txt").is_err());
        assert!(safe_join(root, "C:/WINDOWS/system32").is_err());
    }

    #[cfg(windows)]
    #[test]
    fn a_real_command_reports_its_exit_code() {
        let dir = tempfile::tempdir().unwrap();
        materialize(
            dir.path(),
            &[CodeFile::new("notes.txt", "hello-from-worktree")],
        )
        .unwrap();
        let found = run_command(
            "powershell -NoProfile -Command \"if (Select-String -Quiet -Path 'notes.txt' -Pattern 'hello-from-worktree') { exit 0 } else { exit 1 }\"",
            dir.path(),
        )
        .unwrap();
        assert!(found.succeeded(), "{found:?}");
        let missing = run_command(
            "powershell -NoProfile -Command \"if (Select-String -Quiet -Path 'notes.txt' -Pattern 'nope') { exit 0 } else { exit 7 }\"",
            dir.path(),
        )
        .unwrap();
        assert_eq!(missing.exit_code, 7);
    }
}
