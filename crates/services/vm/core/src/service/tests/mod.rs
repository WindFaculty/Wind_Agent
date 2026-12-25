use super::exec::ExecGuard;
use super::gui::store_download;
use super::resources::{MemoryOps, set_memory_serialized};
use super::sync::SYNC_LOG_CAP;
use super::*;
use crate::autoscale::AUTOSCALE_COOLDOWN;
use crate::guestd::install::{GUESTD_TOKEN_FILE, guestd_binary_path_with};
use crate::guestd::test_support::{WAIT, handshake_ok};
use windagent_guestd_proto::{Event, ExitInfo, Frame, Op, Reply};
use windagent_types::{TurnId, VersionToken};

mod exec;
mod guestd_a;
mod guestd_b;
mod gui;
mod import;
mod lifecycle;
mod resources;
mod stops;
mod sync;
mod terminal;

/// A folder on disk that writes what it is told and remembers each commit.
struct TestFolder {
    root: PathBuf,
    commits: StdMutex<Vec<(ChangeOrigin, Vec<FolderChange>)>>,
}

impl TestFolder {
    fn open(root: &Path) -> Arc<Self> {
        Arc::new(Self {
            root: root.to_path_buf(),
            commits: StdMutex::default(),
        })
    }

    fn commits(&self) -> Vec<(ChangeOrigin, Vec<FolderChange>)> {
        self.commits.lock().expect("commits").clone()
    }

    fn version_of(&self, path: &str) -> Result<VersionToken, String> {
        let bytes = std::fs::read(self.root.join(path)).map_err(|e| e.to_string())?;
        if bytes.contains(&0) {
            return Err("tệp đích nhị phân".into());
        }
        Ok(VersionToken {
            sha256: sha256_hex(&bytes),
            size: SafeU64::saturating(bytes.len() as u64),
            mtime_ms: SafeU64::new(0),
        })
    }
}

impl VmFolder for TestFolder {
    fn root(&self) -> &Path {
        &self.root
    }

    fn display_root(&self) -> &Path {
        &self.root
    }

    fn revision(&self) -> BoxFuture<'_, u64> {
        let revision = self.commits().len() as u64;
        Box::pin(async move { revision })
    }

    fn prepare(&self, path: &str, write: FolderWrite) -> Result<FolderChange, String> {
        let version = match write {
            FolderWrite::Create(_) => None,
            FolderWrite::Replace(_) | FolderWrite::Delete => Some(self.version_of(path)?),
        };
        Ok(FolderChange {
            path: path.to_string(),
            write,
            version,
        })
    }

    fn commit<'a>(
        &'a self,
        origin: ChangeOrigin,
        changes: Vec<FolderChange>,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            for change in &changes {
                let file = self.root.join(&change.path);
                match &change.write {
                    FolderWrite::Create(text) | FolderWrite::Replace(text) => {
                        std::fs::write(file, text)
                    }
                    FolderWrite::Delete => std::fs::remove_file(file),
                }
                .map_err(|e| e.to_string())?;
            }
            self.commits
                .lock()
                .expect("commits")
                .push((origin, changes));
            Ok(())
        })
    }
}

fn folder_of(folder: &Arc<TestFolder>) -> Arc<dyn VmFolder> {
    folder.clone()
}

fn any_origin() -> ChangeOrigin {
    ChangeOrigin {
        session_id: SessionId::from("s1"),
        call: None,
    }
}

fn test_tmp(tag: &str) -> PathBuf {
    let tmp = std::env::temp_dir().join(format!(
        "windagent-vm-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    tmp
}

fn sample_sync_entry(stamp: u64) -> VmSyncEntry {
    VmSyncEntry {
        at_ms: SafeU64::new(stamp),
        direction: VmSyncDirection::HostToVm,
        trigger: VmSyncTrigger::TurnStart,
        files_changed: SafeU64::new(stamp),
        files_deleted: SafeU64::new(0),
        conflicts: Vec::new(),
        duration_ms: SafeU64::new(1),
        error: None,
    }
}

struct FakeMemoryOps {
    label: &'static str,
    state: MemoryState,
    log: Arc<StdMutex<Vec<String>>>,
}

impl FakeMemoryOps {
    fn record(&self, event: &str) {
        self.log
            .lock()
            .expect("log poisoned")
            .push(format!("{}:{event}", self.label));
    }
}

impl MemoryOps for FakeMemoryOps {
    fn query(&self) -> BoxFuture<'_, Result<MemoryState, VmOperationError>> {
        Box::pin(async move {
            self.record("query");
            tokio::task::yield_now().await;
            Ok(self.state)
        })
    }

    fn set_plugged(&self, bytes: u64) -> BoxFuture<'_, Result<MemoryState, VmOperationError>> {
        Box::pin(async move {
            self.record(&format!("plug:{bytes}"));
            tokio::task::yield_now().await;
            Ok(self.state)
        })
    }

    fn apply_guest(&self, change: MemoryChange) -> BoxFuture<'_, Result<(), VmOperationError>> {
        Box::pin(async move {
            self.record(&format!(
                "guest:{}:{}",
                change.action == MemoryAction::Add,
                change.size
            ));
            tokio::task::yield_now().await;
            Ok(())
        })
    }
}

fn test_service(name: &str) -> VmService {
    let tmp = std::env::temp_dir().join(format!(
        "windagent-vm-{name}-{}-{}",
        std::process::id(),
        now_epoch_ms()
    ));
    VmService::new(VmRoot::new(tmp))
}

fn register_fake(
    service: &VmService,
    owner: &str,
    session: &str,
    command: &str,
    started_ms: u64,
) -> (
    String,
    tokio::sync::mpsc::UnboundedReceiver<ExecRequest>,
    ExecGuard,
) {
    service.exec_registry.register(NewExec {
        owner_session_id: owner.to_string(),
        session_id: SessionId::from(session),
        tool_call_id: Some(ToolCallId::from("call-1")),
        command: command.to_string(),
        cwd_guest: "/tmp/work".to_string(),
        started_ms,
        guestd: false,
    })
}

struct FakeGuiTemplateOps {
    downloads: AtomicU64,
    builds: AtomicU64,
    gate: StdMutex<Option<tokio::sync::oneshot::Receiver<()>>>,
    fail: Option<String>,
}

impl FakeGuiTemplateOps {
    fn new() -> Self {
        Self {
            downloads: AtomicU64::new(0),
            builds: AtomicU64::new(0),
            gate: StdMutex::new(None),
            fail: None,
        }
    }
}

impl GuiTemplateOps for FakeGuiTemplateOps {
    fn download<'a>(&'a self, root: &'a VmRoot) -> BoxFuture<'a, Result<PathBuf, String>> {
        Box::pin(async move {
            self.downloads.fetch_add(1, Ordering::SeqCst);
            let receiver = self.gate.lock().expect("gate poisoned").take();
            if let Some(receiver) = receiver {
                let _ = receiver.await;
            }
            Ok(root.data_root.join("fake-cua-driver.tar.gz"))
        })
    }

    fn build(
        &self,
        manager: &VmManager,
        _tarball: &Path,
        progress: &dyn Fn(&str),
    ) -> Result<GuiTemplateManifest, String> {
        self.builds.fetch_add(1, Ordering::SeqCst);
        progress("đang cài gói giả");
        if let Some(message) = &self.fail {
            return Err(message.clone());
        }
        let root = manager.root();
        std::fs::create_dir_all(windagent_vm::gui_template::templates_dir(root))
            .map_err(|e| e.to_string())?;
        std::fs::write(template_path(root), b"fake-template").map_err(|e| e.to_string())?;
        let manifest = GuiTemplateManifest {
            version: TEMPLATE_VERSION.to_string(),
            cua_driver_version: windagent_vm::gui_template::CUA_DRIVER_VERSION.to_string(),
            cua_driver_sha256: CUA_DRIVER_SHA256.to_string(),
            created_ms: 1,
            size_bytes: 13,
        };
        let bytes = serde_json::to_vec(&manifest).map_err(|e| e.to_string())?;
        std::fs::write(windagent_vm::gui_template::manifest_path(root), bytes)
            .map_err(|e| e.to_string())?;
        Ok(manifest)
    }
}

async fn wait_gui_template(
    service: &Arc<VmService>,
    done: impl Fn(&GuiTemplateState) -> bool,
) -> GuiTemplateInfo {
    for _ in 0..400 {
        let info = service.gui_template(false).await;
        if done(&info.state) {
            return info;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("chờ template GUI quá lâu");
}

fn guestd_spawn_for_test(request_id: &str) -> SpawnRequest {
    SpawnRequest {
        request_id: request_id.to_string(),
        command: "echo hi".to_string(),
        cwd: "/tmp/work".to_string(),
        env: Vec::new(),
        stdin: false,
        pty: None,
        timeout_ms: Some(30_000),
        tag: Some(request_id.to_string()),
    }
}

fn exit_info(code: Option<i32>, signal: Option<i32>) -> ExitInfo {
    ExitInfo {
        code,
        signal,
        duration_ms: 1,
        timed_out: false,
    }
}

#[allow(clippy::too_many_arguments)]
fn sample_record(
    exec_id: &str,
    request_id: &str,
    tag: Option<&str>,
    command: &str,
    started_ms: u64,
    state: ExecState,
    stdout_len: u64,
    stderr_len: u64,
) -> windagent_guestd_proto::ExecRecord {
    windagent_guestd_proto::ExecRecord {
        exec_id: exec_id.to_string(),
        request_id: request_id.to_string(),
        tag: tag.map(str::to_string),
        pid: 42,
        command: command.to_string(),
        cwd: "/tmp/work".to_string(),
        started_ms,
        state,
        stdout_len,
        stderr_len,
        pty: false,
        stdin_open: true,
    }
}
