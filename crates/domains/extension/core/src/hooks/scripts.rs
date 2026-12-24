//! The scripts a hook command refers to: what the user approves is the command
//! together with their content.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use windagent_extension_api::HookScriptContent;

use windagent_text::sha256_hex;

/// Hard size limit for a referenced script to be shown in the approval
/// dialog and covered by the approval hash. Larger scripts are never read;
/// their hook cannot be approved (SEC-G5-003).
pub const HOOK_SCRIPT_MAX_BYTES: usize = 1024 * 1024;

/// Result of resolving in-workspace scripts referenced by a hook command.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScriptAnalysis {
    pub scripts: Vec<HookScriptContent>,
    pub warnings: Vec<String>,
    /// True when a referenced in-workspace script exceeds
    /// [`HOOK_SCRIPT_MAX_BYTES`] and therefore cannot be approved.
    pub oversized: bool,
}

/// Computes the approval hash over `hook_id` plus every referenced in-workspace
/// script's path and SHA-256 (SEC-G5-003, DES-G5-010).
#[must_use]
pub fn compute_approval_hash(hook_id: &str, scripts: &[HookScriptContent]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(hook_id.as_bytes());
    for script in scripts {
        hasher.update(b"\n");
        hasher.update(script.path.as_bytes());
        hasher.update(b":");
        hasher.update(script.sha256.as_bytes());
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Splits a hook command string into shell-like tokens while respecting single
/// and double quotes and shell separators (`;`, `|`, `&`, `(`, `)`).
#[must_use]
pub fn tokenize_command(command: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut chars = command.chars().peekable();

    while let Some(ch) = chars.next() {
        match quote {
            Some(q) => {
                if ch == '\\' && q == '"' && chars.peek() == Some(&'"') {
                    let _ = chars.next();
                    current.push('"');
                } else if ch == q {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            None => match ch {
                '\'' | '"' => quote = Some(ch),
                c if c.is_whitespace() => {
                    if !current.is_empty() {
                        tokens.push(std::mem::take(&mut current));
                    }
                }
                ';' | '|' | '&' | '(' | ')' => {
                    if !current.is_empty() {
                        tokens.push(std::mem::take(&mut current));
                    }
                }
                other => current.push(other),
            },
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

const SCRIPT_EXTENSIONS: &[&str] = &[
    "ps1", "psm1", "psd1", "bat", "cmd", "sh", "bash", "zsh", "py", "pyw", "js", "mjs", "cjs",
    "ts", "mts", "cts", "rb", "pl", "php",
];

fn has_script_extension(token: &str) -> bool {
    let Some(ext) = Path::new(token).extension().and_then(|e| e.to_str()) else {
        return false;
    };
    SCRIPT_EXTENSIONS
        .iter()
        .any(|candidate| ext.eq_ignore_ascii_case(candidate))
}

/// Returns true for Windows `cmd.exe`-style slash switches like `/c`, `/d`, `/s`, `/k`, `/q`.
fn is_windows_slash_flag(token: &str) -> bool {
    if !token.starts_with('/') {
        return false;
    }
    let rest = &token[1..];
    !rest.is_empty()
        && !rest.contains('/')
        && !rest.contains('\\')
        && !rest.contains('.')
        && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'?')
}

fn is_url(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

/// Identifies tokens that look like script file references (for warning when
/// they do not resolve or resolve outside the workspace root, SEC-G5-003).
fn is_script_looking_token(token: &str, after_file_flag: bool) -> bool {
    if token.is_empty() || is_windows_slash_flag(token) || is_url(token) {
        return false;
    }
    if after_file_flag {
        return true;
    }
    if has_script_extension(token) {
        return true;
    }
    if token.starts_with("./")
        || token.starts_with(".\\")
        || token.starts_with("../")
        || token.starts_with("..\\")
        || token.starts_with("~/")
        || token.starts_with("~\\")
        || token.contains("../")
        || token.contains("..\\")
    {
        return true;
    }
    // Relative path with a directory separator (e.g. `scripts/check` or `tools\run`),
    // or Unix-style absolute path with multiple segments (`/tmp/check`).
    if token.contains('/') || token.contains('\\') {
        if is_windows_system_exe(token) {
            return false;
        }
        return true;
    }
    false
}

fn is_windows_system_exe(token: &str) -> bool {
    let path = Path::new(token);
    path.is_absolute()
        && path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
}

/// Analyzes `command` tokens against `workspace_root` to find every referenced
/// in-workspace regular file (hashed into the approval hash and shown in the
/// approval dialog) and collect warnings for script-looking tokens that do not
/// resolve or resolve outside the workspace (SEC-G5-003, DES-G5-010).
#[must_use]
pub fn analyze_command_scripts(command: &str, workspace_root: &Path) -> ScriptAnalysis {
    let mut analysis = ScriptAnalysis::default();
    let Ok(canonical_root) = fs::canonicalize(workspace_root) else {
        return analysis;
    };

    let raw_tokens = tokenize_command(command);
    let mut seen_paths: HashSet<PathBuf> = HashSet::new();
    let mut seen_warnings: HashSet<String> = HashSet::new();
    let mut after_file_flag = false;

    for token in raw_tokens {
        if token.is_empty() {
            continue;
        }
        if token.starts_with('-') && !token.starts_with("./") && !token.starts_with("../") {
            let lower = token.to_ascii_lowercase();
            after_file_flag = lower == "-file" || lower == "--file" || lower == "-f";
            if let Some((_, rhs)) = token.split_once('=')
                && !rhs.is_empty()
            {
                inspect_candidate_token(
                    rhs,
                    true,
                    workspace_root,
                    &canonical_root,
                    &mut seen_paths,
                    &mut seen_warnings,
                    &mut analysis,
                );
                after_file_flag = false;
            }
            continue;
        }

        inspect_candidate_token(
            &token,
            after_file_flag,
            workspace_root,
            &canonical_root,
            &mut seen_paths,
            &mut seen_warnings,
            &mut analysis,
        );
        after_file_flag = false;
    }

    analysis.scripts.sort_by(|a, b| a.path.cmp(&b.path));
    analysis
}

/// Extensions probed for extensionless relative tokens, mirroring how
/// `cmd.exe` resolves a bare command name through `PATHEXT`.
fn pathext_extensions() -> Vec<String> {
    let raw = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
    raw.split(';')
        .filter_map(|ext| {
            let ext = ext.trim();
            if ext.is_empty() {
                None
            } else if ext.starts_with('.') {
                Some(ext.to_string())
            } else {
                Some(format!(".{ext}"))
            }
        })
        .collect()
}

/// Hashes one resolved in-workspace script into `analysis`, honoring the
/// [`HOOK_SCRIPT_MAX_BYTES`] hard limit from metadata before reading.
fn record_script_file(
    canonical: PathBuf,
    relative: PathBuf,
    seen_paths: &mut HashSet<PathBuf>,
    seen_warnings: &mut HashSet<String>,
    analysis: &mut ScriptAnalysis,
) {
    if !seen_paths.insert(canonical.clone()) {
        return;
    }
    let rel_normalized = relative.to_string_lossy().replace('\\', "/");
    let mut warn_oversized = |analysis: &mut ScriptAnalysis| {
        analysis.oversized = true;
        let warning =
            format!("Tệp script {rel_normalized} lớn hơn 1 MiB, hook này không thể được duyệt");
        if seen_warnings.insert(warning.clone()) {
            analysis.warnings.push(warning);
        }
    };
    match fs::metadata(&canonical) {
        Ok(meta) if meta.len() > HOOK_SCRIPT_MAX_BYTES as u64 => {
            warn_oversized(analysis);
            return;
        }
        Ok(_) => {}
        Err(error) => {
            let warning = format!(
                "Không đọc được tệp script '{rel_normalized}' để tính approval hash: {error}"
            );
            if seen_warnings.insert(warning.clone()) {
                analysis.warnings.push(warning);
            }
            return;
        }
    }
    match fs::read(&canonical) {
        Ok(bytes) if bytes.len() > HOOK_SCRIPT_MAX_BYTES => warn_oversized(analysis),
        Ok(bytes) => {
            let sha256 = sha256_hex(&bytes);
            analysis.scripts.push(HookScriptContent {
                path: rel_normalized,
                sha256,
                content: String::from_utf8_lossy(&bytes).into_owned(),
            });
        }
        Err(error) => {
            let warning = format!(
                "Không đọc được tệp script '{rel_normalized}' để tính approval hash: {error}"
            );
            if seen_warnings.insert(warning.clone()) {
                analysis.warnings.push(warning);
            }
        }
    }
}

fn inspect_candidate_token(
    token: &str,
    after_file_flag: bool,
    workspace_root: &Path,
    canonical_root: &Path,
    seen_paths: &mut HashSet<PathBuf>,
    seen_warnings: &mut HashSet<String>,
    analysis: &mut ScriptAnalysis,
) {
    if is_windows_slash_flag(token) || is_url(token) {
        return;
    }

    let token_path = Path::new(token);
    let candidate = if token_path.is_absolute() {
        token_path.to_path_buf()
    } else {
        workspace_root.join(token_path)
    };

    let mut candidates = vec![candidate.clone()];
    // PATHEXT mirroring: `check` must cover `check.cmd` when the bare token
    // does not resolve to a file itself.
    let direct_is_file = fs::canonicalize(&candidate).is_ok_and(|path| path.is_file());
    if !direct_is_file && !token_path.is_absolute() && token_path.extension().is_none() {
        for ext in pathext_extensions() {
            candidates.push(workspace_root.join(format!("{token}{ext}")));
        }
    }

    let mut resolved_inside = false;
    let mut outside_direct = false;
    for (index, candidate) in candidates.iter().enumerate() {
        let Ok(canonical) = fs::canonicalize(candidate) else {
            continue;
        };
        if !canonical.is_file() {
            continue;
        }
        match canonical.strip_prefix(canonical_root) {
            Ok(relative) => {
                let relative = relative.to_path_buf();
                record_script_file(canonical, relative, seen_paths, seen_warnings, analysis);
                resolved_inside = true;
            }
            Err(_) if index == 0 => outside_direct = true,
            Err(_) => {}
        }
    }

    if outside_direct {
        // Resolved to an existing regular file OUTSIDE the workspace root.
        if is_script_looking_token(token, after_file_flag) {
            let warning = format!(
                "Token '{token}' trỏ tới tệp ngoài workspace và không được bao phủ bởi approval hash."
            );
            if seen_warnings.insert(warning.clone()) {
                analysis.warnings.push(warning);
            }
        }
        return;
    }
    if resolved_inside {
        return;
    }

    // Did not resolve to an existing regular file.
    if is_script_looking_token(token, after_file_flag) {
        let warning = format!(
            "Token '{token}' trông như đường dẫn script nhưng không phân giải được thành tệp trong workspace và không được bao phủ bởi approval hash."
        );
        if seen_warnings.insert(warning.clone()) {
            analysis.warnings.push(warning);
        }
    }
}

/// Opens every referenced script read-only (on Windows sharing reads only:
/// no write, no delete), re-hashes it from the open handle, and returns the
/// handles to keep alive until the hook child has been spawned, closing the
/// TOCTOU window between the approval hash check and execution.
pub(super) fn lock_and_rehash_scripts(
    scripts: &[HookScriptContent],
    workspace_root: &Path,
) -> Result<Vec<fs::File>, ()> {
    use std::io::Read as _;
    let mut handles = Vec::with_capacity(scripts.len());
    for script in scripts {
        let path = workspace_root.join(&script.path);
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt as _;
            // FILE_SHARE_READ (0x1) only.
            let _ = options.share_mode(0x0000_0001);
        }
        let mut file = options.open(&path).map_err(|_| ())?;
        let mut bytes = Vec::new();
        std::io::Read::take(&mut file, HOOK_SCRIPT_MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| ())?;
        if bytes.len() > HOOK_SCRIPT_MAX_BYTES || sha256_hex(&bytes) != script.sha256 {
            return Err(());
        }
        handles.push(file);
    }
    Ok(handles)
}
