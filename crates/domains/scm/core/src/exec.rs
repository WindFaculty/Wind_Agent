//! Direct process execution for host Git/Gh commands (TASK-ORCH-019).
//!
//! Commands are spawned without a shell (except `.cmd`/`.bat` shims on
//! Windows, which are resolved through `PATH`/`PATHEXT`), with
//! `CREATE_NO_WINDOW`, captured stdout+stderr, a hard timeout and a bounded
//! result. Hooks run normally: nothing here ever passes `--no-verify`.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

/// Maximum captured output kept inline (2 MiB) before middle truncation.
pub const COMMAND_OUTPUT_LIMIT: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    pub ok: bool,
    pub exit_code: Option<i32>,
    pub output: String,
    pub truncated: bool,
}

/// Truncates text in the middle keeping `head_percent` of the limit at the
/// start and the rest at the end, with an explicit omission marker.
#[must_use]
pub fn truncate_middle(text: &str, limit: usize, head_percent: usize) -> (String, bool) {
    if text.len() <= limit {
        return (text.to_string(), false);
    }
    let total_chars = text.chars().count();
    if total_chars <= limit {
        return (text.to_string(), false);
    }
    let head_chars = limit.saturating_mul(head_percent.clamp(1, 99)) / 100;
    let tail_chars = limit.saturating_sub(head_chars);
    let omitted = total_chars.saturating_sub(head_chars + tail_chars);
    let head: String = text.chars().take(head_chars).collect();
    let tail: String = text
        .chars()
        .skip(total_chars.saturating_sub(tail_chars))
        .collect();
    (
        format!("{head}\n[... {omitted} characters omitted ...]\n{tail}"),
        true,
    )
}

fn pathext_entries() -> Vec<String> {
    std::env::var("PATHEXT")
        .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string())
        .split(';')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(str::to_string)
        .collect()
}

/// Resolves a bare program name through `PATH` (and `PATHEXT` on Windows),
/// or uses an explicit path when `program` contains a separator.
#[must_use]
pub fn resolve_program(program: &str) -> Option<PathBuf> {
    let has_separator = program.contains(['\\', '/']);
    if has_separator {
        let path = PathBuf::from(program);
        if path.is_file() {
            return Some(path);
        }
        #[cfg(windows)]
        for ext in pathext_entries() {
            let candidate = PathBuf::from(format!("{program}{ext}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        return None;
    }
    let path_var = std::env::var_os("PATH")?;
    let extensions = pathext_entries();
    for dir in std::env::split_paths(&path_var) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let direct = dir.join(program);
        if direct.is_file() {
            return Some(direct);
        }
        for ext in &extensions {
            let candidate = dir.join(format!("{program}{ext}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn is_batch_shim(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case("cmd") || extension.eq_ignore_ascii_case("bat")
        })
}

fn build_command(
    program: &Path,
    args: &[String],
    root: &Path,
    extra_env: &[(&str, &str)],
) -> tokio::process::Command {
    let mut command = if is_batch_shim(program) {
        let mut command = tokio::process::Command::new("cmd.exe");
        command.arg("/C").arg(program).args(args);
        command
    } else {
        let mut command = tokio::process::Command::new(program);
        command.args(args);
        command
    };
    command
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_EDITOR", "true")
        .env("GIT_SEQUENCE_EDITOR", "true")
        .env("GIT_PAGER", "cat")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("LC_ALL", "C");
    for (key, value) in extra_env {
        command.env(key, value);
    }
    #[cfg(windows)]
    {
        command.creation_flags(0x0800_0000);
    }
    command
}

/// Runs `program` with `args` in `root`, capturing combined stdout/stderr.
pub async fn run_program(
    root: &Path,
    program: &str,
    args: &[String],
    timeout_s: u64,
) -> Result<CommandOutput, String> {
    let resolved = resolve_program(program)
        .ok_or_else(|| format!("Không tìm thấy lệnh `{program}` trên PATH."))?;
    let mut command = build_command(&resolved, args, root, &[]);
    let timeout = Duration::from_secs(timeout_s.clamp(1, 1800));
    let output = tokio::time::timeout(timeout, command.output())
        .await
        .map_err(|_| format!("Lệnh `{program}` quá thời gian ({timeout_s}s)."))?
        .map_err(|error| format!("Không chạy được `{program}`: {error}"))?;
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !text.is_empty() && !stderr.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&stderr);
    let ok = output.status.success();
    let exit_code = output.status.code();
    let (output, truncated) = truncate_middle(&text, COMMAND_OUTPUT_LIMIT, 65);
    Ok(CommandOutput {
        ok,
        exit_code,
        output,
        truncated,
    })
}

/// Runs `git` in `root` with fixed arguments (no shell interpolation).
pub async fn run_git(root: &Path, args: &[&str], timeout_s: u64) -> Result<CommandOutput, String> {
    let args: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
    run_program(root, "git", &args, timeout_s).await
}

/// Runs `gh` in `root` with fixed arguments.
pub async fn run_gh(root: &Path, args: &[&str], timeout_s: u64) -> Result<CommandOutput, String> {
    let args: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
    run_program(root, "gh", &args, timeout_s).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_middle_keeps_head_and_tail_with_marker() {
        let text = "abcdefghijklmnopqrstuvwxyz";
        let (short, truncated) = truncate_middle(text, 100, 65);
        assert!(!truncated);
        assert_eq!(short, text);
        let (long, truncated) = truncate_middle(text, 10, 65);
        assert!(truncated);
        assert!(long.contains("characters omitted"));
        assert!(long.starts_with("abcde"));
        assert!(long.ends_with("wxyz"));
    }

    #[test]
    fn truncate_middle_is_char_boundary_safe_for_unicode() {
        let text = "Tiếng Việt có dấu — rất dài để cắt giữa an toàn";
        let (long, truncated) = truncate_middle(text, 16, 50);
        assert!(truncated);
        assert!(long.contains("characters omitted"));
    }
}
