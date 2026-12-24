//! What the classifier says about a command line.

use crate::{CanonicalPath, PermissionCategory, SandboxMode};

/// Context the caller must supply for scope checks.
#[derive(Debug, Clone, Copy)]
pub struct CommandContext<'a> {
    pub workspace_root: &'a CanonicalPath,
    pub secret_dirs: &'a [CanonicalPath],
}

/// One matched ask-list category and the statement that triggered it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandMatch {
    pub category: PermissionCategory,
    pub segment: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Classification {
    pub matches: Vec<CommandMatch>,
    pub dynamic: bool,
}

impl Classification {
    #[must_use]
    pub fn contains(&self, category: PermissionCategory) -> bool {
        self.matches.iter().any(|item| item.category == category)
    }
}

/// Which sandbox backend `run_command` should use (DES-G4-073).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxBackend {
    Restricted,
    JobOnly,
}

/// Restricted by default; job_only when the user configured it, when the
/// command needs the network override, or when it is in a group that already
/// passed the install/download or git-remote ask (Schannel HTTPS fails under
/// the restricted token).
#[must_use]
pub fn sandbox_backend(
    mode: SandboxMode,
    classification: &Classification,
    network: bool,
) -> SandboxBackend {
    match mode {
        SandboxMode::JobOnly => SandboxBackend::JobOnly,
        SandboxMode::Restricted
            if network
                || classification.contains(PermissionCategory::InstallOrDownload)
                || classification.contains(PermissionCategory::GitRemoteOrReset) =>
        {
            SandboxBackend::JobOnly
        }
        SandboxMode::Restricted => SandboxBackend::Restricted,
    }
}

fn option_name(option: &str) -> &str {
    option.split_once('=').map_or(option, |(name, _)| name)
}

/// Tùy chọn làm Git in các dòng trong tệp chứ không chỉ tên hay số lượng.
#[must_use]
pub fn prints_changes(option: &str) -> bool {
    if option.starts_with("--") {
        return matches!(
            option_name(option),
            "--patch" | "--unified" | "--word-diff" | "--check"
        );
    }
    option.starts_with('-') && option.contains(['p', 'u', 'U'])
}
