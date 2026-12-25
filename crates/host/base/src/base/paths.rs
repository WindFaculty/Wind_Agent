//! Where a profile keeps its files.

use std::path::{Path, PathBuf};
use std::{fs, io};

use windagent_types::Profile;

#[derive(Debug, Clone)]
pub struct HostPaths {
    pub profile: Profile,
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub log_dir: PathBuf,
    pub sessions_dir: PathBuf,
    pub default_workspace_dir: PathBuf,
    /// Where the service programs are. Without it, or without a program, the
    /// service runs inside the host.
    pub programs_dir: Option<PathBuf>,
}

impl HostPaths {
    /// Runs the services whose program is in `folder` as processes.
    #[must_use]
    pub fn with_programs(mut self, folder: Option<PathBuf>) -> Self {
        self.programs_dir = folder;
        self
    }

    /// The program of a service, such as `code`, when it is installed.
    #[must_use]
    pub fn service_program(&self, name: &str) -> Option<PathBuf> {
        let file = format!("windagent-{name}-service{}", std::env::consts::EXE_SUFFIX);
        let program = self.programs_dir.as_ref()?.join(file);
        program.is_file().then_some(program)
    }

    pub fn from_root(profile: Profile, base_root: &Path) -> io::Result<Self> {
        let id = profile.app_identifier();
        let config_dir = base_root.join(id).join("config");
        let data_dir = base_root.join(id).join("data");
        let log_dir = base_root.join(id).join("logs");
        Self::new(profile, config_dir, data_dir, log_dir)
    }

    pub fn for_system_profile(profile: Profile) -> io::Result<Self> {
        let id = profile.app_identifier();
        let appdata = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let local_appdata = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let config_dir = appdata.join(id).join("config");
        let data_dir = local_appdata.join(id).join("data");
        let log_dir = local_appdata.join(id).join("logs");
        Self::new(profile, config_dir, data_dir, log_dir)
    }

    pub fn new(
        profile: Profile,
        config_dir: PathBuf,
        data_dir: PathBuf,
        log_dir: PathBuf,
    ) -> io::Result<Self> {
        let sessions_dir = data_dir.join("sessions");
        let default_workspace_dir = data_dir.join("workspaces").join("default");
        for dir in [
            &config_dir,
            &data_dir,
            &log_dir,
            &sessions_dir,
            &default_workspace_dir,
        ] {
            fs::create_dir_all(dir)?;
        }
        Ok(Self {
            profile,
            config_dir,
            data_dir,
            log_dir,
            sessions_dir,
            default_workspace_dir,
            programs_dir: None,
        })
    }

    pub fn state_file(&self) -> PathBuf {
        self.sessions_dir.join("state.json")
    }

    pub fn events_file(&self) -> PathBuf {
        self.sessions_dir.join("events.jsonl")
    }

    pub fn audit_file(&self) -> PathBuf {
        self.sessions_dir.join("audit.jsonl")
    }

    pub fn workspaces_file(&self) -> PathBuf {
        // G2 keeps its own registry file so the v3 `config/workspaces.json`
        // (protocol v3 workspace records) is never read or overwritten here.
        self.config_dir.join("workspaces.g2.json")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dev_and_production_share_no_folder() {
        let root = tempfile::tempdir().expect("temp");
        let dev = HostPaths::from_root(Profile::Dev, root.path()).expect("dev");
        let production = HostPaths::from_root(Profile::Production, root.path()).expect("prod");
        for (paths, id) in [
            (&dev, "io.windagent.v2.dev"),
            (&production, "io.windagent.v2"),
        ] {
            let own = root.path().join(id);
            for folder in [&paths.config_dir, &paths.data_dir, &paths.log_dir] {
                assert!(folder.is_dir() && folder.starts_with(&own), "{folder:?}");
            }
        }
    }
}
