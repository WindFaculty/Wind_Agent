//! What every part of the host stands on: the profile folder, settings, logs,
//! the index and the events.
//!
//! Nothing here knows a domain. A function that needs only these takes
//! `&Base`; callers holding a wider state pass it as is, because each layer
//! dereferences to the one below (`HostState` → `Models` → `Base`).

pub mod events;
pub mod index;
pub mod paths;
pub mod settings;

use std::io;
use std::path::Path;
use std::sync::{Arc, RwLock};

use tokio_util::sync::CancellationToken;
use windagent_audit::AuditLog;
use windagent_db::Db;
use windagent_disk::{ObjectStore, ProfileRoot};
use windagent_events::Events;
use windagent_session_store::SessionConfigStore;
use windagent_setting_api::HostSettings;
use windagent_types::Profile;

use self::index::IndexHandle;
use self::settings::default_settings;
use crate::base::paths::HostPaths;
use crate::work::WorkStore;
use windagent_log::HostLog;

pub struct Base {
    pub profile: Profile,
    pub paths: HostPaths,
    pub profile_root: ProfileRoot,
    pub objects: ObjectStore,
    pub audit: Arc<AuditLog>,
    pub settings: RwLock<HostSettings>,
    pub settings_lock: tokio::sync::Mutex<()>,
    /// Rules a changed `settings` must follow, from the modules above.
    pub check_settings: fn(&HostSettings) -> Result<(), String>,
    pub index: Arc<IndexHandle>,
    /// Schedules, runs, worktrees, the company tier and orchestration.
    pub work: Arc<WorkStore>,
    /// The database of what the user keeps; each domain opens its own tables
    /// in it.
    pub library: Arc<Db>,
    pub session_config: SessionConfigStore,
    pub log: Arc<HostLog>,
    pub shutdown: CancellationToken,
    pub events: Events,
}

impl Base {
    /// Folder of the profile that `paths` describes.
    pub fn profile_root(paths: &HostPaths) -> ProfileRoot {
        ProfileRoot::new(
            paths
                .config_dir
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| paths.config_dir.clone()),
        )
    }

    pub fn open(
        paths: HostPaths,
        settings: HostSettings,
        check_settings: fn(&HostSettings) -> Result<(), String>,
    ) -> io::Result<Arc<Self>> {
        let profile_root = Self::profile_root(&paths);
        let audit = AuditLog::open(profile_root.clone())
            .map_err(|error| io::Error::other(error.to_string()))?;
        let work = WorkStore::open(&profile_root.work_db())
            .map_err(|error| io::Error::other(error.to_string()))?;
        let library = Db::open(profile_root.library_db()).map_err(io::Error::other)?;
        let library = Arc::new(library);
        Ok(Arc::new(Self {
            work: Arc::new(work),
            session_config: SessionConfigStore::open(Arc::clone(&library))
                .map_err(io::Error::other)?,
            library,
            profile: paths.profile,
            objects: ObjectStore::new(&profile_root),
            audit: Arc::new(audit),
            settings: RwLock::new(settings),
            settings_lock: tokio::sync::Mutex::new(()),
            check_settings,
            index: Arc::new(IndexHandle::default()),
            log: Arc::new(HostLog::new(profile_root.logs_dir())),
            shutdown: CancellationToken::new(),
            events: Events::default(),
            paths,
            profile_root,
        }))
    }

    pub fn settings_snapshot(&self) -> HostSettings {
        self.settings
            .read()
            .map(|settings| settings.clone())
            .unwrap_or_else(|_| default_settings())
    }
}
