//! Profile and workspace-local path layout (DES-G3-006).

use std::fmt;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use windagent_types::{SessionId, WorkspaceId};

/// Directory that holds workspace-local state inside a workspace root.
pub const WORKSPACE_STATE_DIR: &str = ".windagent";

/// Subdirectory of `<profile>/catalog` holding local team packages
/// (`<profile>/catalog/teams/<key>/`, Phase 8).
pub const TEAMS_CATALOG_DIR: &str = "teams";

/// Folder of the profile that holds everything the app records. Settings,
/// keys, skills and memory files stay outside it. A layout that old code
/// cannot read gets a new folder, so data of an earlier version is left as is.
const DATA_DIR: &str = "data-v4";

/// Root of a WindAgent profile or workspace-local storage directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileRoot {
    root: PathBuf,
}

impl ProfileRoot {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Workspace-local session storage: `<workspace>/.windagent/`.
    pub fn workspace_local(workspace: &Path) -> Self {
        Self::new(workspace.join(WORKSPACE_STATE_DIR))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// `data-v4/`: databases, session logs, objects, journals, checkpoints and
    /// the audit trail.
    pub fn data_dir(&self) -> PathBuf {
        self.root.join(DATA_DIR)
    }

    pub fn sessions_dir(&self) -> PathBuf {
        self.data_dir().join("sessions")
    }

    /// `sessions/<yyyy>/<session_id>.jsonl`.
    pub fn session_log(&self, year: u16, session_id: &SessionId) -> PathBuf {
        self.sessions_dir()
            .join(format!("{year:04}"))
            .join(format!("{session_id}.jsonl"))
    }

    /// Index of the session logs. It can be rebuilt from them.
    pub fn session_db(&self) -> PathBuf {
        self.data_dir().join("session.db")
    }

    /// Schedules, runs, orchestration and the company tier.
    pub fn work_db(&self) -> PathBuf {
        self.data_dir().join("work.db")
    }

    /// What the user keeps: memory reports, extensions, notes, notifications,
    /// session settings and the assistant's conversations.
    pub fn library_db(&self) -> PathBuf {
        self.data_dir().join("library.db")
    }

    /// Money spent on models.
    pub fn gateway_db(&self) -> PathBuf {
        self.data_dir().join("gateway.db")
    }

    /// Activity of the virtual machines.
    pub fn vm_db(&self) -> PathBuf {
        self.data_dir().join("vm.db")
    }

    pub fn audit_dir(&self) -> PathBuf {
        self.data_dir().join("audit")
    }

    /// `audit/<yyyy-mm>.jsonl`.
    pub fn audit_path(&self, year: i32, month: u32) -> PathBuf {
        self.audit_dir().join(format!("{year:04}-{month:02}.jsonl"))
    }

    pub fn objects_dir(&self) -> PathBuf {
        self.data_dir().join("objects")
    }

    /// `objects/<aa>/<sha256>`.
    pub fn object_path(&self, hash: &Sha256Hex) -> PathBuf {
        let text = hash.as_str();
        self.objects_dir().join(&text[..2]).join(text)
    }

    /// Journals of every workspace, one folder each.
    pub fn journals_dir(&self) -> PathBuf {
        self.data_dir().join("journal")
    }

    pub fn journal_dir(&self, workspace_id: &WorkspaceId) -> PathBuf {
        self.journals_dir().join(workspace_id.as_str())
    }

    pub fn catalog_dir(&self) -> PathBuf {
        self.root.join("catalog")
    }

    /// Local team catalog packages (`<profile>/catalog/teams`).
    pub fn teams_dir(&self) -> PathBuf {
        self.catalog_dir().join(TEAMS_CATALOG_DIR)
    }

    pub fn config_dir(&self) -> PathBuf {
        self.root.join("config")
    }

    /// Host-owned workspace hook approval store (`<profile>/config/hook-approvals.json`, SEC-G5-003).
    pub fn hook_approvals_path(&self) -> PathBuf {
        self.config_dir().join("hook-approvals.json")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.root.join("logs")
    }

    /// Persistent Edge user-data-dir owned by WindAgent (`<profile>/browser/edge-profile`).
    pub fn browser_profile_dir(&self) -> PathBuf {
        self.root.join("browser").join("edge-profile")
    }

    /// Directory for browser downloads approved by the user (`<profile>/browser/downloads`).
    pub fn browser_downloads_dir(&self) -> PathBuf {
        self.root.join("browser").join("downloads")
    }

    pub fn cache_dir(&self) -> PathBuf {
        self.root.join("cache")
    }

    /// Profile skill store root (`<profile>/skills`).
    pub fn skills_dir(&self) -> PathBuf {
        self.root.join("skills")
    }

    /// Skills installed from Git after preview confirmation (`<profile>/skills/installed`).
    pub fn skills_installed_dir(&self) -> PathBuf {
        self.skills_dir().join("installed")
    }

    /// User-authored skills created via `skills/upsert` (`<profile>/skills/authored`).
    pub fn skills_authored_dir(&self) -> PathBuf {
        self.skills_dir().join("authored")
    }

    /// Host staging directory for two-phase Git skill installs (`<profile>/cache/skills-staging`).
    pub fn skills_staging_dir(&self) -> PathBuf {
        self.cache_dir().join("skills-staging")
    }

    /// Per-workspace checkpoint storage directory (`data-v4/checkpoints/<workspace_id>`).
    pub fn checkpoints_dir(&self, workspace_id: &WorkspaceId) -> PathBuf {
        self.data_dir()
            .join("checkpoints")
            .join(workspace_id.as_str())
    }

    /// Persistent memory directory (`<profile>/memory/` or `<workspace>/.windagent/memory/`).
    pub fn memory_dir(&self) -> PathBuf {
        self.root.join("memory")
    }

    /// PH21 company employee documents root (`<profile>/company/employees/`).
    pub fn company_employees_dir(&self) -> PathBuf {
        self.root.join("company").join("employees")
    }

    /// One employee's document folder with a path-safe storage key.
    pub fn employee_dir(&self, employee_id: &str) -> PathBuf {
        self.company_employees_dir()
            .join(employee_storage_key(employee_id))
    }
}

/// Deterministic, path-traversal-safe folder name for an employee id:
/// simple ASCII ids are kept; anything else (or a Windows device name) is
/// encoded as `_h_<hex>` so two different ids never collide.
#[must_use]
pub fn employee_storage_key(employee_id: &str) -> String {
    const RESERVED: &[&str] = &[
        "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
        "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
    ];
    let simple = !employee_id.is_empty()
        && employee_id.len() <= 48
        && employee_id
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        && employee_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        && !employee_id.contains("..")
        && !RESERVED.contains(&employee_id.to_ascii_lowercase().as_str());
    if simple {
        employee_id.to_string()
    } else {
        let hex: String = employee_id
            .as_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        format!("_h_{hex}")
    }
}

/// Creates `<workspace>/.windagent/.gitignore` containing `*` when missing.
///
/// Idempotent: an existing file is never modified.
pub fn ensure_workspace_gitignore(workspace: &Path) -> io::Result<()> {
    let state_dir = workspace.join(WORKSPACE_STATE_DIR);
    fs::create_dir_all(&state_dir)?;
    let path = state_dir.join(".gitignore");
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
    {
        Ok(mut file) => {
            file.write_all(b"*\n")?;
            file.sync_all()?;
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_and_workspace_local_paths_follow_the_disk_layout() {
        let profile = ProfileRoot::new("C:/profile");
        let session = SessionId::from("s1");
        assert_eq!(
            profile.session_log(2026, &session),
            PathBuf::from("C:/profile/data-v4/sessions/2026/s1.jsonl")
        );
        assert_eq!(
            profile.session_db(),
            PathBuf::from("C:/profile/data-v4/session.db")
        );
        assert_eq!(
            profile.work_db(),
            PathBuf::from("C:/profile/data-v4/work.db")
        );
        assert_eq!(
            profile.audit_path(2026, 1),
            PathBuf::from("C:/profile/data-v4/audit/2026-01.jsonl")
        );
        assert_eq!(
            profile.journal_dir(&WorkspaceId::from("w1")),
            PathBuf::from("C:/profile/data-v4/journal/w1")
        );
        assert_eq!(
            profile.checkpoints_dir(&WorkspaceId::from("w1")),
            PathBuf::from("C:/profile/data-v4/checkpoints/w1")
        );
        assert_eq!(profile.catalog_dir(), PathBuf::from("C:/profile/catalog"));
        assert_eq!(
            profile.teams_dir(),
            PathBuf::from("C:/profile/catalog/teams")
        );
        assert_eq!(profile.memory_dir(), PathBuf::from("C:/profile/memory"));
        assert_eq!(
            ProfileRoot::workspace_local(Path::new("C:/repo")).memory_dir(),
            PathBuf::from("C:/repo/.windagent/memory")
        );
        assert_eq!(
            ProfileRoot::workspace_local(Path::new("C:/repo")).root(),
            Path::new("C:/repo/.windagent")
        );
    }

    #[test]
    fn workspace_gitignore_is_created_once_and_never_truncated() {
        let dir = tempfile::tempdir().unwrap();
        ensure_workspace_gitignore(dir.path()).unwrap();
        let path = dir.path().join(".windagent").join(".gitignore");
        assert_eq!(fs::read_to_string(&path).unwrap(), "*\n");

        fs::write(&path, "keep me\n").unwrap();
        ensure_workspace_gitignore(dir.path()).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "keep me\n");
    }
}

const HEX: &[u8; 16] = b"0123456789abcdef";

/// Text that is not a lowercase hex SHA-256.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidHash(pub String);

impl fmt::Display for InvalidHash {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "invalid sha256 hash: {}", self.0)
    }
}

impl std::error::Error for InvalidHash {}

/// Lowercase hex SHA-256 of stored bytes.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Sha256Hex(String);

impl Sha256Hex {
    pub fn from_digest(digest: &[u8]) -> Self {
        let mut text = String::with_capacity(digest.len() * 2);
        for byte in digest {
            text.push(HEX[usize::from(byte >> 4)] as char);
            text.push(HEX[usize::from(byte & 0x0f)] as char);
        }
        Self(text)
    }

    pub fn parse(value: &str) -> Result<Self, InvalidHash> {
        let valid = value.len() == 64
            && value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
        if valid {
            Ok(Self(value.to_string()))
        } else {
            Err(InvalidHash(value.to_string()))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Sha256Hex {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl AsRef<str> for Sha256Hex {
    fn as_ref(&self) -> &str {
        &self.0
    }
}
