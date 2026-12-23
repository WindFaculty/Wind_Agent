//! Kho bền của máy ảo đứng riêng, kho ảnh của nhật ký hoạt động và nguồn đo
//! số liệu cho `windagent-vm-metrics`.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use sha2::{Digest, Sha256};
use windagent_api_v4::ns::vm as q;
use windagent_api_v4::value::SafeU64;
use windagent_store::{ObjectStore, Sha256Hex};
use windagent_vm::winproc;
use windagent_vm::{VmManager, VmSpec, VmState};
use windagent_vm_activity::{ActivityStore, FrameStore};
use windagent_vm_metrics::{Reading, Source};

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

impl Machines {
    pub fn open(root: &Path) -> Self {
        let path = root.join("vm-machines.json");
        let list = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str::<File>(&text).ok())
            .map(|file| file.machines)
            .unwrap_or_default();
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

    pub fn upsert(&self, machine: StandaloneMachine) -> io::Result<()> {
        {
            let mut list = self.lock();
            if let Some(slot) = list.iter_mut().find(|item| item.name == machine.name) {
                *slot = machine;
            } else {
                list.push(machine);
            }
            self.save(&list)?;
        }
        Ok(())
    }

    pub fn remove(&self, name: &str) -> io::Result<()> {
        let mut list = self.lock();
        list.retain(|item| item.name != name);
        self.save(&list)
    }

    fn save(&self, list: &[StandaloneMachine]) -> io::Result<()> {
        let body = serde_json::to_vec_pretty(&File {
            machines: list.to_vec(),
        })
        .map_err(io::Error::other)?;
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&self.path, body)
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

pub fn open_activities(state: &HostState) -> io::Result<Arc<ActivityStore>> {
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

/// Đo một máy đứng riêng.
pub struct StandaloneSource {
    pub manager: Arc<VmManager>,
    pub key: String,
    pub spec: VmSpec,
}

impl Source for StandaloneSource {
    async fn read(&self) -> Option<Reading> {
        let manager = Arc::clone(&self.manager);
        let key = self.key.clone();
        let spec = self.spec.clone();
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

pub fn host_machine(state: &HostState) -> q::HostMachine {
    let memory = winproc::host_memory();
    let (total, _) = disk_space(state.profile_root.root());
    q::HostMachine {
        os: if cfg!(windows) {
            "Windows 11".to_owned()
        } else {
            std::env::consts::OS.to_owned()
        },
        cpus: memory.logical_cpus.max(1),
        memory_mib: SafeU64::new(memory.total_mib),
        disk_gib: SafeU64::new(total.unwrap_or(0) / GIB),
    }
}

/// Giờ hiện tại tính bằng mili giây.
pub fn now() -> u64 {
    u64::try_from(now_ms()).unwrap_or(0)
}

/// Tập id đã thêm nguồn đo, để không thêm trùng.
pub fn mark_measured(set: &Mutex<HashSet<String>>, key: &str) -> bool {
    set.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(key.to_owned())
}
