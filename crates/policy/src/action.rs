//! What a tool wants to do, plus the canonical action hash used by approval tokens.

use std::net::IpAddr;

use serde_json::Value;
use sha2::{Digest, Sha256};
use windagent_memory_api::MemoryScope;

/// A path already canonicalised by the caller: lower case, `\` separators and
/// no `\\?\` verbatim prefix.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CanonicalPath(String);

impl CanonicalPath {
    #[must_use]
    pub fn new(path: &str) -> Self {
        Self(normalize_path(path))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Segment-aware containment check (already case-insensitive).
    #[must_use]
    pub fn is_within(&self, root: &Self) -> bool {
        path_is_within(&self.0, &root.0)
    }
}

impl From<&str> for CanonicalPath {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

/// Facts about a path computed by the caller (the workspace engine).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PathFacts {
    pub inside_workspace: bool,
    pub is_secret: bool,
    /// Profile store, WindAgent config or `.git/` internals (SEC-G3-001).
    pub is_protected: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Shell {
    Bash,
    Pwsh,
    Cmd,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum AgentKind {
    Internal,
    External(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserActionKind {
    Click,
    Type { submit: bool },
    Press { submit: bool },
    Select,
    Scroll,
    Tabs,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BrowserTargetFacts {
    pub origin: String,
    pub tag: String,
    pub role: String,
    pub text: String,
    pub is_password_or_otp: bool,
    pub form_has_password: bool,
    pub is_submit_control: bool,
    pub payment_url: bool,
    pub is_button_or_link: bool,
    pub form_submit_text: String,
}

/// One tool action, described in terms the policy layer can decide on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    ReadFile {
        path: CanonicalPath,
        facts: PathFacts,
    },
    WriteFile {
        path: CanonicalPath,
        facts: PathFacts,
    },
    DeleteFile {
        path: CanonicalPath,
        facts: PathFacts,
    },
    RunCommand {
        command_line: String,
        shell: Shell,
        cwd: PathFacts,
        /// Classifier context: absolute command arguments are compared with this root.
        workspace_root: CanonicalPath,
        /// Directories where `*.sqlite3` counts as a secret file.
        secret_dirs: Vec<CanonicalPath>,
        /// The caller asked for the job_only backend (`network: true`), which
        /// requires the install/download approval.
        network: bool,
        /// The caller checked on disk that a read-only command stays inside the
        /// project and starts no other program (a link, a Git setting). Only
        /// then may a listed Git Bash command run without asking.
        checked_read: bool,
    },
    WebFetch {
        url: String,
        resolved_addrs: Vec<IpAddr>,
    },
    WebSearch,
    SpawnAgent {
        kind: AgentKind,
        first_use_in_session: bool,
    },
    BrowserOpen {
        url: String,
        /// Addresses resolved before the policy decision; empty when the URL
        /// was not resolved (for example a denied scheme or a direct caller).
        resolved_addrs: Vec<IpAddr>,
    },
    BrowserAction {
        kind: BrowserActionKind,
        target: BrowserTargetFacts,
    },
    BrowserDownload {
        url: String,
        suggested_filename: String,
    },
    /// A worker reading or acting on a Windows application. `sensitive`
    /// actions are only ever approved by a person.
    DesktopControl {
        /// Full path of the application executable, or the name to open.
        app: String,
        operation: String,
        /// Element and value acted on.
        target: String,
        /// Extra line for the person approving: which model receives the
        /// content, or what the window says.
        notice: String,
        sensitive: bool,
    },
    /// Call to an external MCP server tool (DES-G5-107, SEC-G5-004).
    ExternalToolCall {
        server: String,
        tool: String,
        schema_hash: String,
        read_only_hint: bool,
    },
    MemoryWrite {
        scope: MemoryScope,
    },
    Other,
}

/// Normalise a path for comparisons and the action hash: strip quotes and the
/// `\\?\` prefix, use `\` separators and lower case.
#[must_use]
pub fn normalize_path(path: &str) -> String {
    let mut path = path.trim();
    if path.len() >= 2
        && ((path.starts_with('"') && path.ends_with('"'))
            || (path.starts_with('\'') && path.ends_with('\'')))
    {
        path = &path[1..path.len() - 1];
    }
    let path = if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = path.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        path.to_string()
    };
    path.replace('/', "\\").to_lowercase()
}

fn path_is_within(path: &str, root: &str) -> bool {
    let root = root.trim_end_matches('\\');
    if root.is_empty() {
        return false;
    }
    if path == root {
        return true;
    }
    path.strip_prefix(root)
        .is_some_and(|rest| rest.starts_with('\\'))
}

/// Protected locations for hard deny rules: the whole profile store (which
/// contains the WindAgent config) and the workspace `.git/` directory.
#[must_use]
pub fn is_protected_path(path: &str, profile_root: &str, workspace_root: &str) -> bool {
    let path = CanonicalPath::new(path);
    let profile = CanonicalPath::new(profile_root);
    let workspace = CanonicalPath::new(workspace_root);
    // A worktree lives under `<profile>/worktrees/<id>` (ADR-G3-008); its files
    // are the user's code, not WindAgent state. Everything else in the profile
    // store stays protected, and `.git` stays protected.
    let worktrees = CanonicalPath::new(&format!(
        "{}\\worktrees",
        profile.as_str().trim_end_matches('\\')
    ));
    let workspace_is_worktree = !workspace.as_str().is_empty() && workspace.is_within(&worktrees);
    if !profile_root.trim().is_empty()
        && path.is_within(&profile)
        && !(workspace_is_worktree && path.is_within(&workspace))
    {
        return true;
    }
    if workspace.as_str().is_empty() || !path.is_within(&workspace) {
        return false;
    }
    let root = workspace.as_str().trim_end_matches('\\');
    let relative = path
        .as_str()
        .strip_prefix(root)
        .unwrap_or_default()
        .trim_start_matches('\\');
    relative == ".git" || relative.starts_with(".git\\")
}

/// SHA-256 of the tool name plus canonical JSON arguments. Object keys are
/// sorted; string values that look like paths are normalised like
/// [`CanonicalPath`] so `C:/X` and `c:\x` hash the same.
#[must_use]
pub fn action_hash(tool_name: &str, args: &Value) -> [u8; 32] {
    let mut canonical = String::new();
    write_canonical_json(args, &mut canonical);
    let mut hasher = Sha256::new();
    hasher.update(tool_name.as_bytes());
    hasher.update([0u8]);
    hasher.update(canonical.as_bytes());
    hasher.finalize().into()
}

/// Lowercase hex SHA-256 over canonical JSON (sorted keys, exact string values)
/// for MCP tool input schemas (DES-G5-107, SEC-G5-004).
#[must_use]
pub fn canonical_schema_hash(schema: &Value) -> String {
    let mut canonical = String::new();
    write_exact_canonical_json(schema, &mut canonical);
    let digest = Sha256::digest(canonical.as_bytes());
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn write_exact_canonical_json(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::Number(number) => out.push_str(&number.to_string()),
        Value::String(text) => match serde_json::to_string(text) {
            Ok(encoded) => out.push_str(&encoded),
            Err(_) => out.push_str("\"\""),
        },
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_exact_canonical_json(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (index, key) in keys.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                match serde_json::to_string(key) {
                    Ok(encoded) => out.push_str(&encoded),
                    Err(_) => out.push_str("\"\""),
                }
                out.push(':');
                if let Some(item) = map.get(key) {
                    write_exact_canonical_json(item, out);
                }
            }
            out.push('}');
        }
    }
}

fn write_canonical_json(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::Number(number) => out.push_str(&number.to_string()),
        Value::String(text) => {
            let normalized = if looks_like_path(text) {
                normalize_path(text)
            } else {
                text.clone()
            };
            match serde_json::to_string(&normalized) {
                Ok(encoded) => out.push_str(&encoded),
                Err(_) => out.push_str("\"\""),
            }
        }
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_canonical_json(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (index, key) in keys.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                match serde_json::to_string(key) {
                    Ok(encoded) => out.push_str(&encoded),
                    Err(_) => out.push_str("\"\""),
                }
                out.push(':');
                if let Some(item) = map.get(key) {
                    write_canonical_json(item, out);
                }
            }
            out.push('}');
        }
    }
}

fn looks_like_path(value: &str) -> bool {
    if value.contains("://") {
        return false;
    }
    let bytes = value.as_bytes();
    value.contains('\\')
        || value.contains('/')
        || value.starts_with('~')
        || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn canonical_paths_lowercase_and_use_backslashes() {
        assert_eq!(
            CanonicalPath::new(r"C:/Users/Admin/File.TXT").as_str(),
            r"c:\users\admin\file.txt"
        );
        assert_eq!(CanonicalPath::new(r"\\?\C:\Temp").as_str(), r"c:\temp");
        assert_eq!(
            CanonicalPath::new(r"\\?\UNC\Server\Share\x").as_str(),
            r"\\server\share\x"
        );
    }

    #[test]
    fn containment_is_segment_aware() {
        let root = CanonicalPath::new(r"C:\Workspace");
        assert!(CanonicalPath::new(r"c:\workspace\file.txt").is_within(&root));
        assert!(CanonicalPath::new(r"C:\WorkSpace").is_within(&root));
        assert!(!CanonicalPath::new(r"C:\workspacelab\x").is_within(&root));
        assert!(!CanonicalPath::new(r"C:\").is_within(&root));
    }

    #[test]
    fn protected_paths_cover_profile_root_and_git_internals() {
        let profile = r"C:\Users\Admin\AppData\Roaming\WindAgentV2.Dev";
        let workspace = r"C:\Workspace";
        assert!(is_protected_path(
            r"C:\Users\Admin\AppData\Roaming\WindAgentV2.Dev\config.json",
            profile,
            workspace
        ));
        assert!(is_protected_path(
            r"C:\Workspace\.git\HEAD",
            profile,
            workspace
        ));
        assert!(is_protected_path(r"C:\Workspace\.git", profile, workspace));
        assert!(!is_protected_path(
            r"C:\Workspace\src\main.rs",
            profile,
            workspace
        ));
        assert!(!is_protected_path(
            r"C:\Other\.git\HEAD",
            profile,
            workspace
        ));
        // A worktree under the profile is user code, except for `.git`.
        let worktree = r"C:\Users\Admin\AppData\Roaming\WindAgentV2.Dev\worktrees\abc";
        assert!(!is_protected_path(
            r"C:\Users\Admin\AppData\Roaming\WindAgentV2.Dev\worktrees\abc\src\main.rs",
            profile,
            worktree
        ));
        assert!(is_protected_path(
            r"C:\Users\Admin\AppData\Roaming\WindAgentV2.Dev\worktrees\abc\.git",
            profile,
            worktree
        ));
        assert!(is_protected_path(
            r"C:\Users\Admin\AppData\Roaming\WindAgentV2.Dev\config\settings.json",
            profile,
            worktree
        ));
    }

    #[test]
    fn action_hash_ignores_key_order_and_path_spelling() {
        let left = json!({"path": "C:/Work/File.txt", "content": "x", "n": 1});
        let right = json!({"n": 1, "content": "x", "path": r"c:\work\file.txt"});
        assert_eq!(
            action_hash("write_file", &left),
            action_hash("write_file", &right)
        );
        assert_ne!(
            action_hash("read_file", &left),
            action_hash("write_file", &left)
        );
        assert_ne!(
            action_hash("write_file", &left),
            action_hash("write_file", &json!({"n": 2}))
        );
        assert_ne!(
            action_hash("read_file", &json!({"path": "C:/a"})),
            action_hash("read_file", &json!({"path": "C:/b"}))
        );
    }

    #[test]
    fn canonical_schema_hash_ignores_key_order_and_detects_schema_changes() {
        let s1 = json!({
            "type": "object",
            "properties": { "b": { "type": "number" }, "a": { "type": "string" } },
            "required": ["a"]
        });
        let s2 = json!({
            "required": ["a"],
            "properties": { "a": { "type": "string" }, "b": { "type": "number" } },
            "type": "object"
        });
        let s3 = json!({
            "type": "object",
            "properties": { "a": { "type": "string" }, "b": { "type": "integer" } },
            "required": ["a"]
        });
        let h1 = canonical_schema_hash(&s1);
        let h2 = canonical_schema_hash(&s2);
        let h3 = canonical_schema_hash(&s3);
        assert_eq!(h1.len(), 64);
        assert_eq!(h1, h2);
        assert_ne!(h1, h3);
    }
}
