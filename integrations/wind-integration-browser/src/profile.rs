//! Persistent Edge profile with a single owner and a restart-surviving session
//! (AC10).
//!
//! The user-data directory is supplied by the caller, derived from the WP01
//! channel layout, so stable and beta never share a profile namespace. Exactly
//! one task may own a profile at a time: the second `open` on a busy profile is
//! rejected with the current owner instead of silently racing it. The session
//! is a boolean login state persisted inside the profile, so a restart within
//! the same profile keeps the login; an expired session reports `needs_login`.
//! Cookie material is never exposed — only the login state is.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

const LOCK_FILE: &str = "wind-owner.lock";
const SESSION_FILE: &str = "wind-session.json";

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ProfileError {
    #[error("profile {profile_root:?} is already owned by {owner:?}")]
    Busy { profile_root: String, owner: String },
    #[error("profile I/O error: {0}")]
    Io(String),
}

/// The persisted, secret-free session state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionState {
    pub logged_in: bool,
    #[serde(default)]
    pub expires_at: Option<i64>,
}

impl SessionState {
    pub fn logged_out() -> Self {
        Self {
            logged_in: false,
            expires_at: None,
        }
    }

    /// Whether the login is still usable at `now_secs`.
    pub fn is_active(&self, now_secs: i64) -> bool {
        self.logged_in && self.expires_at.is_none_or(|expires| now_secs < expires)
    }
}

impl Default for SessionState {
    fn default() -> Self {
        Self::logged_out()
    }
}

/// One exclusive owner of a persistent profile. The lock is released on drop.
#[derive(Debug)]
pub struct EdgeProfile {
    root: PathBuf,
    owner: String,
    released: bool,
}

impl EdgeProfile {
    /// Open (creating if needed) the persistent profile at `root` and take
    /// exclusive ownership for `owner`. A second concurrent open is refused.
    pub fn open(root: impl Into<PathBuf>, owner: &str) -> Result<Self, ProfileError> {
        let root = root.into();
        fs::create_dir_all(&root).map_err(io_error)?;
        let lock_path = root.join(LOCK_FILE);
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock_path)
        {
            Ok(mut file) => {
                let _ = writeln!(file, "{owner}");
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                let existing = fs::read_to_string(&lock_path)
                    .ok()
                    .map(|text| text.trim().to_string())
                    .filter(|text| !text.is_empty())
                    .unwrap_or_else(|| "unknown".to_string());
                return Err(ProfileError::Busy {
                    profile_root: root.display().to_string(),
                    owner: existing,
                });
            }
            Err(error) => return Err(io_error(error)),
        }
        Ok(Self {
            root,
            owner: owner.to_string(),
            released: false,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn owner(&self) -> &str {
        &self.owner
    }

    fn session_path(&self) -> PathBuf {
        self.root.join(SESSION_FILE)
    }

    /// Persist a login that survives a restart within this profile.
    pub fn login(&self, expires_at: Option<i64>) -> Result<SessionState, ProfileError> {
        let state = SessionState {
            logged_in: true,
            expires_at,
        };
        self.write_session(&state)?;
        Ok(state)
    }

    pub fn logout(&self) -> Result<(), ProfileError> {
        self.write_session(&SessionState::logged_out())
    }

    /// Mark the session expired (e.g. the site invalidated it) without deleting
    /// the profile; the next observation reports `needs_login`.
    pub fn expire(&self) -> Result<(), ProfileError> {
        self.write_session(&SessionState::logged_out())
    }

    pub fn session(&self) -> Result<SessionState, ProfileError> {
        let path = self.session_path();
        if !path.exists() {
            return Ok(SessionState::logged_out());
        }
        let raw = fs::read_to_string(&path).map_err(io_error)?;
        serde_json::from_str(&raw).map_err(|error| ProfileError::Io(error.to_string()))
    }

    /// Whether a fresh manual login is required at `now_secs`.
    pub fn needs_login(&self, now_secs: i64) -> Result<bool, ProfileError> {
        Ok(!self.session()?.is_active(now_secs))
    }

    fn write_session(&self, state: &SessionState) -> Result<(), ProfileError> {
        let raw = serde_json::to_string_pretty(state)
            .map_err(|error| ProfileError::Io(error.to_string()))?;
        fs::write(self.session_path(), raw).map_err(io_error)
    }

    /// Release the ownership lock explicitly; also called on drop.
    pub fn release(&mut self) -> Result<(), ProfileError> {
        if self.released {
            return Ok(());
        }
        self.released = true;
        let lock_path = self.root.join(LOCK_FILE);
        match fs::remove_file(&lock_path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(io_error(error)),
        }
    }
}

impl Drop for EdgeProfile {
    fn drop(&mut self) {
        let _ = self.release();
    }
}

fn io_error(error: std::io::Error) -> ProfileError {
    ProfileError::Io(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_survives_a_restart_and_expiry_needs_login() {
        let dir = tempfile::tempdir().unwrap();
        {
            let profile = EdgeProfile::open(dir.path(), "task-1").unwrap();
            profile.login(Some(2_000)).unwrap();
            assert!(!profile.needs_login(1_000).unwrap());
        }
        let reopened = EdgeProfile::open(dir.path(), "task-1").unwrap();
        assert!(!reopened.needs_login(1_500).unwrap());
        reopened.expire().unwrap();
        assert!(reopened.needs_login(1_500).unwrap());
    }

    #[test]
    fn a_second_owner_is_rejected_until_the_first_releases() {
        let dir = tempfile::tempdir().unwrap();
        let mut first = EdgeProfile::open(dir.path(), "task-1").unwrap();
        let busy = EdgeProfile::open(dir.path(), "task-2");
        assert!(matches!(busy, Err(ProfileError::Busy { .. })));
        first.release().unwrap();
        assert!(EdgeProfile::open(dir.path(), "task-2").is_ok());
    }
}
