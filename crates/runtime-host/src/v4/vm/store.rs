//! Kho bền của máy ảo đứng riêng, kho ảnh của nhật ký hoạt động và nguồn đo
//! số liệu cho `windagent-vm-metrics`.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use sha2::{Digest, Sha256};
use windagent_agent::plan::write_atomic;
use windagent_api_v4::ns::vm as q;
use windagent_api_v4::value::SafeU64;
use windagent_store::{ObjectStore, Sha256Hex};
use windagent_vm::winproc;
use windagent_vm::{VmManager, VmSpec, VmState};
use windagent_vm_activity::{ActivityStore, FrameStore};
use windagent_vm_metrics::{Reading, Source};

use crate::base::Base;
use crate::state::HostState;

use super::super::convert::now_ms;

const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * MIB;

/// Một máy do người dùng tạo bằng `vm.create`, không thuộc phiên nào.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct StandaloneMachine {
    pub name: String,
    pub vcpus: u32,
    pub memory_mib: u64,
    pub disk_gib: u32,
    /// `default`, `proxy_only` hoặc `offline`.
    pub network: String,
    pub updated_ms: u64,
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct File {
    #[serde(default)]
    machines: Vec<StandaloneMachine>,
}

/// Danh sách máy đứng riêng, lưu trong hồ sơ host để còn sau lần khởi động lại.
pub struct Machines {
    path: PathBuf,
    list: Mutex<Vec<StandaloneMachine>>,
}

/// Lỗi tạo máy mới: tên đã có, hoặc không ghi được danh sách.
#[derive(Debug)]
pub enum CreateError {
    Exists,
    Storage(io::Error),
}

impl Machines {
    pub fn open(root: &Path) -> Self {
        let path = root.join("vm-machines.json");
        let list = match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<File>(&text) {
                Ok(file) => file.machines,
                Err(error) => {
                    let backup = root.join(format!(
                        "vm-machines.json.corrupt-{}",
                        super::super::convert::now_ms().max(0)
                    ));
                    eprintln!(
                        "windagent-runtime-host: api v4: vm-machines.json không đọc được ({error}); giữ lại thành {}",
                        backup.display()
                    );
                    if let Err(rename) = std::fs::rename(&path, &backup) {
                        eprintln!(
                            "windagent-runtime-host: api v4: không đổi được tên vm-machines.json hỏng: {rename}"
                        );
                    }
                    Vec::new()
                }
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(error) => {
                eprintln!(
                    "windagent-runtime-host: api v4: không đọc được vm-machines.json: {error}"
                );
                Vec::new()
            }
        };
        Self {
            path,
            list: Mutex::new(list),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Vec<StandaloneMachine>> {
        self.list.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn all(&self) -> Vec<StandaloneMachine> {
        self.lock().clone()
    }

    pub fn find(&self, name: &str) -> Option<StandaloneMachine> {
        self.lock().iter().find(|item| item.name == name).cloned()
    }

    pub fn contains(&self, name: &str) -> bool {
        self.lock().iter().any(|item| item.name == name)
    }

    /// Tạo máy mới; kiểm tên, kể cả xung đột bên ngoài, và ghi danh sách
    /// trong cùng một lần khóa. Ghi lỗi thì danh sách trong bộ nhớ không đổi.
    pub fn create(
        &self,
        machine: StandaloneMachine,
        conflict: impl FnOnce() -> bool,
    ) -> std::result::Result<(), CreateError> {
        let mut list = self.lock();
        if list.iter().any(|item| item.name == machine.name) || conflict() {
            return Err(CreateError::Exists);
        }
        let mut next = list.clone();
        next.push(machine);
        self.save(&next).map_err(CreateError::Storage)?;
        *list = next;
        Ok(())
    }

    /// Ghi đè máy đã có; ghi lỗi thì danh sách trong bộ nhớ không đổi.
    pub fn upsert(&self, machine: StandaloneMachine) -> io::Result<()> {
        let mut list = self.lock();
        let mut next = list.clone();
        if let Some(slot) = next.iter_mut().find(|item| item.name == machine.name) {
            *slot = machine;
        } else {
            next.push(machine);
        }
        self.save(&next)?;
        *list = next;
        Ok(())
    }

    pub fn remove(&self, name: &str) -> io::Result<()> {
        let mut list = self.lock();
        let next: Vec<StandaloneMachine> = list
            .iter()
            .filter(|item| item.name != name)
            .cloned()
            .collect();
        self.save(&next)?;
        *list = next;
        Ok(())
    }

    fn save(&self, list: &[StandaloneMachine]) -> io::Result<()> {
        let body = serde_json::to_vec_pretty(&File {
            machines: list.to_vec(),
        })
        .map_err(io::Error::other)?;
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        write_atomic(&self.path, &body).map_err(io::Error::other)
    }
}

/// Tên thư mục an toàn trong `VmRoot` cho một máy đứng riêng.
pub fn standalone_key(name: &str) -> String {
    let digest = Sha256::digest(name.as_bytes());
    let hex: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
    format!("vm-{hex}")
}

pub fn spec_of(machine: &StandaloneMachine) -> VmSpec {
    VmSpec {
        processors: machine.vcpus.max(1),
        memory_mib: machine.memory_mib.max(1),
        scratch_gib: u64::from(machine.disk_gib.max(1)),
        network: network_of(&machine.network),
        gui: false,
        ..VmSpec::default()
    }
}

pub fn network_of(value: &str) -> windagent_vm::VmNetworkPreset {
    match value {
        "proxy_only" => windagent_vm::VmNetworkPreset::ProxyOnly,
        "offline" => windagent_vm::VmNetworkPreset::Offline,
        _ => windagent_vm::VmNetworkPreset::Default,
    }
}

pub fn network_name(value: q::VmNetworkPreset) -> &'static str {
    match value {
        q::VmNetworkPreset::Default => "default",
        q::VmNetworkPreset::ProxyOnly => "proxy_only",
        q::VmNetworkPreset::Offline => "offline",
    }
}

/// Ảnh chụp của nhật ký hoạt động nằm trong object store của hồ sơ.
pub struct ObjectFrames {
    objects: ObjectStore,
}

impl ObjectFrames {
    pub fn new(objects: ObjectStore) -> Self {
        Self { objects }
    }
}

impl FrameStore for ObjectFrames {
    fn put(&self, bytes: &[u8]) -> io::Result<String> {
        self.objects
            .put_bytes(bytes)
            .map(|hash| hash.as_str().to_owned())
            .map_err(io::Error::other)
    }

    fn remove(&self, id: &str) {
        if let Ok(hash) = Sha256Hex::parse(id) {
            let _ = self.objects.remove(&hash);
        }
    }
}

pub fn open_activities(state: &Base) -> io::Result<Arc<ActivityStore>> {
    let root = state.profile_root.root();
    std::fs::create_dir_all(root)?;
    let frames = Arc::new(ObjectFrames::new(state.objects.clone())) as Arc<dyn FrameStore>;
    let store =
        ActivityStore::open(root.join("vm-activity.sqlite"), frames).map_err(io::Error::other)?;
    Ok(Arc::new(store))
}

/// Đo máy tính chạy host: RAM, đĩa; không có tổng thời gian CPU tích lũy nên
/// `cpu_ratio` để trống.
pub struct HostSource {
    pub root: PathBuf,
}

impl Source for HostSource {
    async fn read(&self) -> Option<Reading> {
        let memory = winproc::host_memory();
        let (disk_total, disk_free) = disk_space(&self.root);
        Some(Reading {
            cpu_time: None,
            processors: memory.logical_cpus.max(1),
            memory_used_bytes: (memory.total_mib > 0)
                .then(|| memory.total_mib.saturating_sub(memory.available_mib) * MIB),
            memory_total_bytes: (memory.total_mib > 0).then(|| memory.total_mib * MIB),
            network_received_bytes: None,
            network_sent_bytes: None,
            disk_used_bytes: disk_total.zip(disk_free).map(|(total, free)| total - free),
            disk_total_bytes: disk_total,
        })
    }
}

/// Đo máy ảo của một phiên qua tiến trình OpenVMM.
pub struct SessionSource {
    pub state: Arc<HostState>,
    pub session_id: String,
}

impl Source for SessionSource {
    async fn read(&self) -> Option<Reading> {
        let state = Arc::clone(&self.state);
        let id = self.session_id.clone();
        tokio::task::spawn_blocking(move || {
            let manager = state.vm.manager();
            let record = manager.record(&id).ok().flatten();
            let spec = record.map(|record| record.spec).unwrap_or_default();
            let status = manager.status(&id).ok()?;
            if status.state != VmState::Running {
                return None;
            }
            let sample = status
                .pid
                .and_then(winproc::ProcHandle::open)
                .and_then(|handle| handle.sample());
            Some(Reading {
                cpu_time: sample.map(|s| Duration::from_nanos(s.cpu_100ns.saturating_mul(100))),
                processors: spec.processors.max(1),
                memory_used_bytes: status.ram_bytes.or_else(|| sample.map(|s| s.ws_bytes)),
                memory_total_bytes: Some(spec.memory_mib.max(1) * MIB),
                network_received_bytes: None,
                network_sent_bytes: None,
                disk_used_bytes: status.scratch_used_bytes,
                disk_total_bytes: Some(spec.scratch_gib.max(1) * GIB),
            })
        })
        .await
        .ok()
        .flatten()
    }
}

/// Đo một máy đứng riêng; đặc tả được tra lại mỗi lần đo vì máy có thể
/// vừa được đổi RAM/nhân.
pub struct StandaloneSource {
    pub manager: Arc<VmManager>,
    pub key: String,
    pub name: String,
    pub machines: Arc<Machines>,
}

impl StandaloneSource {
    fn current_spec(&self) -> VmSpec {
        self.machines
            .find(&self.name)
            .map_or_else(VmSpec::default, |machine| spec_of(&machine))
    }
}

impl Source for StandaloneSource {
    async fn read(&self) -> Option<Reading> {
        let manager = Arc::clone(&self.manager);
        let key = self.key.clone();
        let spec = self.current_spec();
        tokio::task::spawn_blocking(move || {
            let status = manager.status(&key).ok()?;
            if status.state != VmState::Running {
                return None;
            }
            let sample = status
                .pid
                .and_then(winproc::ProcHandle::open)
                .and_then(|handle| handle.sample());
            Some(Reading {
                cpu_time: sample.map(|s| Duration::from_nanos(s.cpu_100ns.saturating_mul(100))),
                processors: spec.processors.max(1),
                memory_used_bytes: status.ram_bytes.or_else(|| sample.map(|s| s.ws_bytes)),
                memory_total_bytes: Some(spec.memory_mib.max(1) * MIB),
                network_received_bytes: None,
                network_sent_bytes: None,
                disk_used_bytes: status.scratch_used_bytes,
                disk_total_bytes: Some(spec.scratch_gib.max(1) * GIB),
            })
        })
        .await
        .ok()
        .flatten()
    }
}

/// Đo máy ảo dùng chung nhiều phiên.
pub struct SharedSource {
    pub state: Arc<HostState>,
    pub name: String,
}

impl Source for SharedSource {
    async fn read(&self) -> Option<Reading> {
        let status = self.state.vm.agent_vm().status(&self.name).await.ok()?;
        if status.state != VmState::Running {
            return None;
        }
        let sample = status
            .pid
            .and_then(winproc::ProcHandle::open)
            .and_then(|handle| handle.sample());
        let total = status.memory_mib.max(1) * MIB;
        let used = match (status.mem_total_mib, status.mem_available_mib) {
            (Some(total_mib), Some(avail_mib)) => {
                Some(total_mib.saturating_sub(avail_mib).saturating_mul(MIB))
            }
            _ => sample.map(|s| s.ws_bytes),
        };
        Some(Reading {
            cpu_time: sample.map(|s| Duration::from_nanos(s.cpu_100ns.saturating_mul(100))),
            processors: status.processors.max(1),
            memory_used_bytes: used,
            memory_total_bytes: Some(total),
            network_received_bytes: None,
            network_sent_bytes: None,
            disk_used_bytes: status
                .disk
                .as_ref()
                .map(|disk| disk.total_bytes.saturating_sub(disk.free_bytes)),
            disk_total_bytes: status.disk.map(|disk| disk.total_bytes),
        })
    }
}

/// Dung lượng đĩa của ổ chứa `root`: (tổng, còn trống), byte.
pub fn disk_space(root: &Path) -> (Option<u64>, Option<u64>) {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        let wide: Vec<u16> = root
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut free_available: u64 = 0;
        let mut total: u64 = 0;
        let mut free: u64 = 0;
        // SAFETY: con trỏ chuỗi kết thúc bằng 0 và các biến đầu ra hợp lệ.
        let ok = unsafe {
            GetDiskFreeSpaceExW(wide.as_ptr(), &mut free_available, &mut total, &mut free)
        };
        if ok != 0 {
            return (Some(total), Some(free));
        }
        (None, None)
    }
    #[cfg(not(windows))]
    {
        let _ = root;
        (None, None)
    }
}

pub fn host_machine(state: &Base) -> q::HostMachine {
    let memory = winproc::host_memory();
    let (total, _) = disk_space(state.profile_root.root());
    q::HostMachine {
        os: std::env::consts::OS.to_owned(),
        cpus: memory.logical_cpus.max(1),
        memory_mib: SafeU64::new(memory.total_mib),
        disk_gib: SafeU64::new(total.unwrap_or(0) / GIB),
    }
}

/// Giờ hiện tại tính bằng mili giây.
pub fn now() -> u64 {
    u64::try_from(now_ms()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Barrier};

    use super::*;
    use windagent_vm::VmRoot;

    fn machine(name: &str, memory_mib: u64) -> StandaloneMachine {
        StandaloneMachine {
            name: name.to_owned(),
            vcpus: 2,
            memory_mib,
            disk_gib: 4,
            network: "default".to_owned(),
            updated_ms: 1,
        }
    }

    #[test]
    fn a_corrupt_file_is_kept_aside_and_not_overwritten() {
        let tmp = tempfile::tempdir().expect("temp");
        let path = tmp.path().join("vm-machines.json");
        std::fs::write(&path, b"{not json").expect("write");
        let machines = Machines::open(tmp.path());
        assert!(machines.all().is_empty());
        assert!(!path.exists());
        let backup = std::fs::read_dir(tmp.path())
            .expect("dir")
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .find(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("vm-machines.json.corrupt-"))
            })
            .expect("backup kept");
        assert_eq!(std::fs::read(&backup).expect("read backup"), b"{not json");
        machines.upsert(machine("m1", 1024)).expect("save");
        assert!(path.is_file());
        assert!(backup.is_file());
    }

    #[test]
    fn a_failed_save_leaves_the_memory_list_unchanged() {
        let tmp = tempfile::tempdir().expect("temp");
        let machines = Machines::open(tmp.path());
        machines.upsert(machine("a", 1024)).expect("seed");
        let path = tmp.path().join("vm-machines.json");
        std::fs::remove_file(&path).expect("remove");
        std::fs::create_dir(&path).expect("block path with dir");
        assert!(machines.upsert(machine("a", 2048)).is_err());
        assert_eq!(machines.find("a").expect("still there").memory_mib, 1024);
        assert!(machines.create(machine("b", 1024), || false).is_err());
        assert!(!machines.contains("b"));
        assert!(machines.remove("a").is_err());
        assert!(machines.contains("a"));
    }

    #[test]
    fn create_checks_name_under_the_same_lock() {
        let tmp = tempfile::tempdir().expect("temp");
        let machines = Arc::new(Machines::open(tmp.path()));
        assert!(matches!(
            machines.create(machine("x", 1024), || true),
            Err(CreateError::Exists)
        ));
        assert!(!machines.contains("x"));
        let barrier = Arc::new(Barrier::new(2));
        let handles: Vec<_> = (0..2)
            .map(|_| {
                let machines = Arc::clone(&machines);
                let barrier = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    barrier.wait();
                    machines.create(machine("race", 1024), || false).is_ok()
                })
            })
            .collect();
        let results: Vec<bool> = handles
            .into_iter()
            .map(|handle| handle.join().expect("join"))
            .collect();
        assert_eq!(results.iter().filter(|ok| **ok).count(), 1);
        assert_eq!(
            machines.all().iter().filter(|m| m.name == "race").count(),
            1
        );
    }

    #[test]
    fn standalone_source_reads_the_current_spec() {
        let tmp = tempfile::tempdir().expect("temp");
        let machines = Arc::new(Machines::open(tmp.path()));
        machines
            .create(machine("vm-a", 1024), || false)
            .expect("create");
        let source = StandaloneSource {
            manager: Arc::new(VmManager::new(VmRoot::new(tmp.path().join("data")))),
            key: standalone_key("vm-a"),
            name: "vm-a".to_owned(),
            machines: Arc::clone(&machines),
        };
        assert_eq!(source.current_spec().memory_mib, 1024);
        let mut updated = machines.find("vm-a").expect("found");
        updated.memory_mib = 2048;
        machines.upsert(updated).expect("update");
        assert_eq!(source.current_spec().memory_mib, 2048);
    }
}
