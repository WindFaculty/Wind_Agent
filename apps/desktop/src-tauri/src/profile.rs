use std::{fs, io, path::PathBuf};
use tauri::{AppHandle, Manager};
use windagent_protocol::Profile;

pub struct ProfilePaths {
    pub profile: Profile,
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub log_dir: PathBuf,
}

impl ProfilePaths {
    pub fn initialize(app: &AppHandle) -> Result<Self, Box<dyn std::error::Error>> {
        let profile = match (tauri::is_dev(), app.config().identifier.as_str()) {
            (true, "io.windagent.v2.dev") => Profile::Dev,
            (false, "io.windagent.v2") => Profile::Production,
            _ => return Err(io::Error::other("WindAgent profile does not match its build").into()),
        };
        let config_dir = app.path().app_config_dir()?.join("config");
        let data_dir = app.path().app_local_data_dir()?.join("data");
        let log_dir = app.path().app_log_dir()?;
        for path in [&config_dir, &data_dir, &log_dir] {
            fs::create_dir_all(path)?;
        }
        Ok(Self {
            profile,
            config_dir,
            data_dir,
            log_dir,
        })
    }
}
