//! What every part of the host stands on: the profile folder, settings, logs,
//! the index and the stream of notifications.
//!
//! Nothing here knows a domain. A function that needs only these takes
//! `&Base`; callers holding a wider state pass it as is, because each layer
//! dereferences to the one below (`HostState` → `Models` → `Base`).

pub mod clock;
pub mod index;
pub mod log;
pub mod notify;
pub mod settings;

use std::io;
use std::path::Path;
use std::sync::{Arc, RwLock};

use tokio_util::sync::CancellationToken;
use windagent_protocol::Profile;
use windagent_protocol::v3::HostSettings;
use windagent_store::{AuditLog, ObjectStore, ProfileRoot};

use self::index::IndexHandle;
use self::log::HostLog;
use self::notify::Notifier;
use self::settings::default_settings;
use crate::memory::HostPaths;
use crate::work::WorkStore;

pub struct Base {
    pub profile: Profile,
    pub paths: HostPaths,
    pub profile_root: ProfileRoot,
    pub objects: ObjectStore,
    pub audit: Arc<AuditLog>,
    pub settings: RwLock<HostSettings>,
    pub settings_lock: tokio::sync::Mutex<()>,
    /// Rules a changed `settings` must follow, from the modules above.
    pub(crate) check_settings: fn(&HostSettings) -> Result<(), String>,
    pub index: Arc<IndexHandle>,
    /// Schedules, runs, worktrees, the company tier and orchestration.
    pub work: Arc<WorkStore>,
    pub log: Arc<HostLog>,
    pub shutdown: CancellationToken,
    notifier: RwLock<Option<Notifier>>,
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
        let work = WorkStore::open(&profile_root.schedules_path())
            .map_err(|error| io::Error::other(error.to_string()))?;
        Ok(Arc::new(Self {
            work: Arc::new(work),
            profile: paths.profile,
            objects: ObjectStore::new(&profile_root),
            audit: Arc::new(audit),
            settings: RwLock::new(settings),
            settings_lock: tokio::sync::Mutex::new(()),
            check_settings,
            index: Arc::new(IndexHandle::default()),
            log: Arc::new(HostLog::new(profile_root.logs_dir())),
            shutdown: CancellationToken::new(),
            notifier: RwLock::new(None),
            paths,
            profile_root,
        }))
    }

    pub(crate) fn set_notifier(&self, notifier: Notifier) {
        if let Ok(mut slot) = self.notifier.write() {
            *slot = Some(notifier);
        }
    }

    pub fn notifier(&self) -> Option<crate::base::notify::Notifier> {
        self.notifier.read().ok().and_then(|slot| slot.clone())
    }

    pub fn settings_snapshot(&self) -> HostSettings {
        self.settings
            .read()
            .map(|settings| settings.clone())
            .unwrap_or_else(|_| default_settings())
    }

    pub(crate) async fn notify_host_update(&self, update: windagent_protocol::v3::HostUpdate) {
        if let Some(notifier) = self.notifier() {
            notifier.notify_host(update).await;
        }
    }

    pub(crate) async fn notify_notice(
        &self,
        level: self::notify::HostNoticeLevel,
        message: impl Into<String>,
    ) {
        if let Some(notifier) = self.notifier() {
            notifier.notify_notice(level, message);
        }
    }
}
