use std::{env, fs, io, path::PathBuf};
use tauri::{AppHandle, Manager};
use windagent_protocol::Profile;

/// Overrides the profile location for acceptance and measurement runs.
///
/// When set it must be an absolute path; the desktop then keeps its own logs
/// under `<root>/logs`, points WebView2's user data at
/// `<root>/data/webview2` and starts the runtime host with `--profile-root
/// <root>` instead of the three per-user directories.
pub const PROFILE_ROOT_ENV: &str = "WINDAGENT_PROFILE_ROOT";
pub struct ProfilePaths {
    pub profile: Profile,
    /// Absolute root selected by [`PROFILE_ROOT_ENV`], `None` for the normal
    /// per-user Tauri directories.
    pub profile_root: Option<PathBuf>,
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub log_dir: PathBuf,
}

/// Parses the profile-root override. A relative path is rejected so a
/// mistyped value cannot silently create a profile inside the process working
/// directory.
pub fn parse_profile_root(value: Option<&str>) -> io::Result<Option<PathBuf>> {
    let Some(value) = value else {
        return Ok(None);
    };
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    let path = PathBuf::from(value);
    if !path.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{PROFILE_ROOT_ENV} must be an absolute path, got: {value}"),
        ));
    }
    Ok(Some(path))
}

/// Reads [`PROFILE_ROOT_ENV`] from the process environment.
pub fn profile_root_from_env() -> io::Result<Option<PathBuf>> {
    parse_profile_root(env::var(PROFILE_ROOT_ENV).ok().as_deref())
}

impl ProfilePaths {
    pub fn initialize(app: &AppHandle) -> Result<Self, Box<dyn std::error::Error>> {
        let profile = match (tauri::is_dev(), app.config().identifier.as_str()) {
            (true, "io.windagent.v2.dev") => Profile::Dev,
            (false, "io.windagent.v2") => Profile::Production,
            _ => return Err(io::Error::other("WindAgent profile does not match its build").into()),
        };
        let profile_root = profile_root_from_env()?;
        let (config_dir, data_dir, log_dir) = match &profile_root {
            Some(root) => (root.join("config"), root.join("data"), root.join("logs")),
            None => (
                app.path().app_config_dir()?.join("config"),
                app.path().app_local_data_dir()?.join("data"),
                app.path().app_log_dir()?,
            ),
        };
        for path in [&config_dir, &data_dir, &log_dir] {
            fs::create_dir_all(path)?;
        }
        Ok(Self {
            profile,
            profile_root,
            config_dir,
            data_dir,
            log_dir,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_root_env_accepts_absolute_paths_only() {
        assert_eq!(parse_profile_root(None).unwrap(), None);
        assert_eq!(parse_profile_root(Some("")).unwrap(), None);
        assert_eq!(
            parse_profile_root(Some(r"C:\temp\wa-profile")).unwrap(),
            Some(PathBuf::from(r"C:\temp\wa-profile"))
        );
        let error = parse_profile_root(Some("relative/profile")).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(error.to_string().contains(PROFILE_ROOT_ENV));
        assert!(error.to_string().contains("absolute"));
    }
}
