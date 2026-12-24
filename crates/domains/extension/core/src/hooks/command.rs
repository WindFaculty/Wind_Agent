//! Turns a hook command into a process to start.

use std::path::Path;

use super::scripts::tokenize_command;

/// Prepares `(program, args, raw_args)` for Windows execution via
/// [`ProcessSupervisor::run_short_lived`] (ADR-G5-004 #5, DES-G5-110).
pub(super) fn prepare_windows_hook_command(
    command: &str,
    workspace_root: &Path,
) -> (String, Vec<String>, Option<String>) {
    let trimmed = command.trim();
    let tokens = tokenize_command(trimmed);
    let first = tokens.first().map(String::as_str).unwrap_or("");

    // Bare `.ps1` file without interpreter prefix: run with pwsh/powershell directly
    // so Windows ShellExecute / cmd never opens an editor window.
    let has_shell_ops = contains_unquoted_shell_ops(trimmed);
    if !has_shell_ops && first.to_ascii_lowercase().ends_with(".ps1") {
        let ps = find_powershell();
        let script_path = normalize_windows_rel_token(first, workspace_root);
        let mut args = vec![
            "-NoProfile".to_string(),
            "-NonInteractive".to_string(),
            "-ExecutionPolicy".to_string(),
            "Bypass".to_string(),
            "-File".to_string(),
            script_path,
        ];
        args.extend(tokens.into_iter().skip(1));
        return (ps, args, None);
    }

    // Normalize leading `./...` or `dir/script.cmd` token slashes for `cmd.exe`,
    // and ensure PowerShell `-Command` propagates `$LASTEXITCODE` (ADR-G5-004).
    let mut prepared = normalize_leading_command_token(trimmed, workspace_root);
    prepared = maybe_append_powershell_lastexitcode(&prepared);

    let comspec = std::env::var("COMSPEC")
        .ok()
        .filter(|path| Path::new(path).is_file())
        .unwrap_or_else(|| r"C:\Windows\System32\cmd.exe".to_string());
    let raw_args = format!("/d /s /c \"{prepared}\"");
    (comspec, Vec::new(), Some(raw_args))
}

fn find_powershell() -> String {
    if let Some(path_os) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_os) {
            let pwsh = dir.join("pwsh.exe");
            if pwsh.is_file() {
                return pwsh.to_string_lossy().into_owned();
            }
        }
    }
    r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe".to_string()
}

fn normalize_windows_rel_token(token: &str, workspace_root: &Path) -> String {
    let candidate = workspace_root.join(token);
    if candidate.is_file() {
        token.replace('/', "\\")
    } else {
        token.to_string()
    }
}

fn contains_unquoted_shell_ops(command: &str) -> bool {
    let mut quote: Option<char> = None;
    for ch in command.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => {}
            None => match ch {
                '\'' | '"' => quote = Some(ch),
                '|' | '&' | ';' | '>' | '<' => return true,
                _ => {}
            },
        }
    }
    false
}

/// Converts forward slashes to backslashes in the leading command token when it
/// points to a local file (e.g. `./x.cmd` -> `.\x.cmd`, `scripts/x.bat` -> `scripts\x.bat`)
/// so `cmd.exe /d /s /c` executes it cleanly instead of treating `/` as a switch.
fn normalize_leading_command_token(command: &str, workspace_root: &Path) -> String {
    let bytes = command.as_bytes();
    if bytes.is_empty() {
        return String::new();
    }
    let (token_start, token_end, quoted) = if bytes[0] == b'"' {
        match command[1..].find('"') {
            Some(rel) => (1, 1 + rel, true),
            None => return command.to_string(),
        }
    } else {
        let end = command
            .find(|ch: char| ch.is_whitespace())
            .unwrap_or(command.len());
        (0, end, false)
    };
    let leading = &command[token_start..token_end];
    if !leading.contains('/') {
        return command.to_string();
    }
    let candidate = workspace_root.join(leading);
    if candidate.is_file() || leading.starts_with("./") || leading.starts_with("../") {
        let fixed = leading.replace('/', "\\");
        if quoted {
            format!("\"{fixed}\"{}", &command[token_end + 1..])
        } else {
            format!("{fixed}{}", &command[token_end..])
        }
    } else {
        command.to_string()
    }
}

/// Appends `$LASTEXITCODE` propagation to inline PowerShell `-Command "..."`
/// invocations when not already present (ADR-G5-004 #5, DES-G5-110).
fn maybe_append_powershell_lastexitcode(command: &str) -> String {
    let lower = command.to_ascii_lowercase();
    let is_ps = lower.starts_with("pwsh ")
        || lower.starts_with("pwsh.exe ")
        || lower.starts_with("powershell ")
        || lower.starts_with("powershell.exe ");
    if !is_ps || lower.contains("$lastexitcode") {
        return command.to_string();
    }
    let has_cmd_flag = lower.contains(" -command ") || lower.contains(" -c ");
    if !has_cmd_flag {
        return command.to_string();
    }
    let trimmed = command.trim_end();
    if let Some(prefix) = trimmed.strip_suffix('"') {
        format!("{prefix}; if ($LASTEXITCODE -ne $null) {{ exit $LASTEXITCODE }}\"")
    } else if let Some(prefix) = trimmed.strip_suffix('\'') {
        format!("{prefix}; if ($LASTEXITCODE -ne $null) {{ exit $LASTEXITCODE }}'")
    } else {
        command.to_string()
    }
}
