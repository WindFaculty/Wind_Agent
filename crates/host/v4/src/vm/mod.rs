//! `vm.*` và hai chủ đề `vms`, `vm:<vm_id>`.
//!
//! Máy ảo của phiên dùng nghiệp vụ máy ảo của phiên; máy đứng riêng do
//! `vm.create` tạo được lưu trong hồ sơ host và boot bằng `VmManager` như
//! mọi máy khác. Số liệu lấy từ `windagent-vm-metrics`, nhật ký hoạt động
//! lấy từ `windagent-vm-activity` với ảnh nằm trong object store.

pub(super) mod convert;
mod core;
mod display;
mod misc;
mod ops;
mod relay;
mod resources;
mod shared;
mod store;

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::broadcast;
use tokio::time::{Duration, MissedTickBehavior, interval};
use windagent_api_v4::ns::vm as q;
use windagent_api_v4::value::{BlobId, Cursor, ExecId, SafeU64, SessionId, VmActivityId, VmId};
use windagent_rpc::Router;
use windagent_vm_activity::{
    Activity, ActivityStore, Category, Kind, NewActivity, Query as ActivityQuery,
};
use windagent_vm_metrics::{Recorder, RecorderOptions, Sample};

use super::{Bridge, Result, error, notification};
use windagent_host_core::state::HostState;
use windagent_host_machines::vm::ops as vm_ops;
use windagent_service_process::ServiceState;

pub(super) use self::convert::not_session;
use self::store::{HostSource, Machines, OwnSource, SharedSource, now, standalone_key};

/// Dữ liệu của namespace máy ảo trong một tiến trình host.
pub struct Vm {
    pub(super) machines: Arc<Machines>,
    pub(super) activities: Option<Arc<ActivityStore>>,
    pub(super) metrics: Arc<Recorder>,
    measured: Mutex<HashSet<String>>,
    /// Trạng thái đã phát gần nhất của từng máy.
    snapshots: Mutex<HashMap<String, q::VmStatus>>,
    /// Số lần xóa máy, tăng dưới khóa `snapshots`. Bộ theo dõi đọc số này
    /// trước khi hỏi trạng thái: số đổi nghĩa là câu trả lời có thể nói về một
    /// máy đã xóa.
    deletions: AtomicU64,
    shared_snapshot: Mutex<Option<q::SharedVmStatus>>,
    /// Số lệnh đang chạy trên từng máy: bộ theo dõi không báo tắt đột ngột
    /// khi lệnh tắt máy chạy xen giữa.
    busy: Mutex<HashMap<String, usize>>,
    /// Lệnh đã thấy của từng máy, để phát `exec.updated` khi đổi.
    execs: Mutex<HashMap<String, HashMap<String, q::VmExec>>>,
    /// Lệnh đã ghi vào nhật ký hoạt động, khóa theo (máy, lệnh).
    recorded: Mutex<HashSet<(String, String)>>,
    /// Trạng thái màn hình đã phát gần nhất.
    pub(super) displays: Mutex<HashMap<(VmId, Option<SessionId>), q::VmDisplayStatus>>,
    /// Lỗi gần nhất của máy khi khởi động hỏng.
    errors: Mutex<HashMap<String, String>>,
}

enum Measure {
    Standalone(store::StandaloneMachine),
    Session,
    Shared,
}

/// Chỉ thêm nguồn đo và đánh dấu khi máy tồn tại và chưa được đo.
fn measured_gate(
    measured: &Mutex<HashSet<String>>,
    key: &str,
    exists: bool,
    add: impl FnOnce(),
) -> bool {
    if !exists {
        return false;
    }
    let mut set = measured.lock().unwrap_or_else(PoisonError::into_inner);
    if set.contains(key) {
        return false;
    }
    add();
    set.insert(key.to_owned());
    true
}

impl Vm {
    pub fn open(state: &windagent_host_machines::vm::Machines) -> io::Result<Self> {
        let root = state.profile_root.root();
        let machines = Arc::new(Machines::open(root));
        let activities = Some(Arc::clone(&state.vm_activities));
        let metrics = Arc::new(Recorder::new(RecorderOptions::default()));
        metrics.add(
            "host",
            HostSource {
                root: root.to_path_buf(),
            },
        );
        Ok(Self {
            machines,
            activities,
            metrics,
            measured: Mutex::new(HashSet::new()),
            snapshots: Mutex::new(HashMap::new()),
            deletions: AtomicU64::new(0),
            shared_snapshot: Mutex::new(None),
            busy: Mutex::new(HashMap::new()),
            execs: Mutex::new(HashMap::new()),
            recorded: Mutex::new(HashSet::new()),
            displays: Mutex::new(HashMap::new()),
            errors: Mutex::new(HashMap::new()),
        })
    }

    pub(super) fn begin(&self, id: &str) -> Busy<'_> {
        *self
            .busy
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(id.to_owned())
            .or_insert(0) += 1;
        Busy {
            vm: self,
            id: id.to_owned(),
        }
    }

    fn is_busy(&self, id: &str) -> bool {
        self.busy
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains_key(id)
    }

    pub(super) fn forget_measured(&self, vm_id: &str) {
        self.measured
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(vm_id);
    }

    /// Thêm nguồn đo khi máy thật sự tồn tại; chỉ đánh dấu sau khi đã thêm.
    pub(super) fn ensure_measured(&self, bridge: &Bridge, vm_id: &str) {
        if vm_id == "host" {
            return;
        }
        let kind = if let Some(machine) = self.machines.find(vm_id) {
            Some(Measure::Standalone(machine))
        } else if bridge.state.session(&vm_id.to_owned().into()).is_some()
            || bridge.state.vm.record(vm_id).is_some()
        {
            Some(Measure::Session)
        } else if shared::is_machine_name(&bridge.state, vm_id) {
            Some(Measure::Shared)
        } else {
            None
        };
        measured_gate(&self.measured, vm_id, kind.is_some(), || {
            let Some(kind) = kind else {
                return;
            };
            match kind {
                Measure::Standalone(machine) => self.metrics.add(
                    vm_id,
                    OwnSource {
                        state: Arc::clone(&bridge.state),
                        machine: standalone_key(&machine.name),
                    },
                ),
                Measure::Session => self.metrics.add(
                    vm_id,
                    OwnSource {
                        state: Arc::clone(&bridge.state),
                        machine: vm_id.into(),
                    },
                ),
                Measure::Shared => self.metrics.add(
                    vm_id,
                    SharedSource {
                        state: Arc::clone(&bridge.state),
                        name: vm_id.to_owned(),
                    },
                ),
            }
        });
    }

    pub(super) fn set_error(&self, vm_id: &str, message: String) {
        self.errors
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(vm_id.to_owned(), message);
    }

    pub(super) fn clear_error(&self, vm_id: &str) {
        self.errors
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(vm_id);
    }

    pub(super) fn error(&self, vm_id: &str) -> Option<String> {
        self.errors
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(vm_id)
            .cloned()
    }

    pub(super) fn publish_status(&self, bridge: &Bridge, status: &q::VmStatus) {
        let mut snapshots = self
            .snapshots
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        snapshots.insert(status.vm_id.0.clone(), status.clone());
        emit_status(bridge, status);
    }

    /// So với ảnh chụp trước (bỏ số đo) rồi lưu và phát dưới cùng một khóa.
    /// Trả `Some(previous)` khi đã phát. `deletions` là số lần xóa đọc trước
    /// khi hỏi trạng thái.
    fn publish_changed_status(
        &self,
        bridge: &Bridge,
        status: &q::VmStatus,
        deletions: u64,
    ) -> Option<Option<q::VmStatus>> {
        let mut snapshots = self
            .snapshots
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let previous = self.keep_changed(&mut snapshots, status, deletions)?;
        emit_status(bridge, status);
        Some(previous)
    }

    fn keep_changed(
        &self,
        snapshots: &mut HashMap<String, q::VmStatus>,
        status: &q::VmStatus,
        deletions: u64,
    ) -> Option<Option<q::VmStatus>> {
        if self.is_busy(status.vm_id.as_str()) || self.deletions() != deletions {
            return None;
        }
        let previous = snapshots.get(status.vm_id.as_str()).cloned();
        if previous
            .as_ref()
            .is_some_and(|old| same_meaningful(old, status))
        {
            return None;
        }
        snapshots.insert(status.vm_id.0.clone(), status.clone());
        Some(previous)
    }

    fn deletions(&self) -> u64 {
        self.deletions.load(Ordering::Acquire)
    }

    fn forget_status(&self, snapshots: &mut HashMap<String, q::VmStatus>, vm_id: &str) {
        snapshots.remove(vm_id);
        self.deletions.fetch_add(1, Ordering::AcqRel);
    }

    pub(super) fn publish_deleted(&self, bridge: &Bridge, vm_id: &str) {
        let mut snapshots = self
            .snapshots
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        self.forget_status(&mut snapshots, vm_id);
        bridge.hub.publish::<q::VmsTopic>(
            None,
            &q::VmsEvent::VmDeleted {
                vm_id: vm_id.into(),
            },
        );
        bridge.hub.invalidate::<q::VmTopic>(Some(vm_id));
    }

    pub(super) fn publish_shared(&self, bridge: &Bridge, status: &q::SharedVmStatus) {
        let mut snapshot = self
            .shared_snapshot
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *snapshot = Some(status.clone());
        emit_shared(bridge, status);
    }

    fn publish_changed_shared(
        &self,
        bridge: &Bridge,
        status: &q::SharedVmStatus,
    ) -> Option<Option<q::SharedVmStatus>> {
        let mut snapshot = self
            .shared_snapshot
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if self.is_busy(&status.name) {
            return None;
        }
        let previous = snapshot.clone();
        if previous
            .as_ref()
            .is_some_and(|old| same_shared_meaningful(old, status))
        {
            return None;
        }
        *snapshot = Some(status.clone());
        emit_shared(bridge, status);
        Some(previous)
    }

    pub(super) fn publish_template(&self, bridge: &Bridge, template: &q::VmTemplate) {
        bridge
            .hub
            .publish::<q::VmsTopic>(None, &q::VmsEvent::GuiTemplateUpdated(template.clone()));
    }

    pub(super) fn publish_display(&self, bridge: &Bridge, status: &q::VmDisplayStatus) {
        let mut displays = self.displays.lock().unwrap_or_else(PoisonError::into_inner);
        let prev = displays.insert(
            (status.vm_id.clone(), status.session_id.clone()),
            status.clone(),
        );
        if prev.as_ref() != Some(status) {
            bridge.hub.publish::<q::VmTopic>(
                Some(status.vm_id.as_str()),
                &q::VmEvent::DisplayUpdated(status.clone()),
            );
        }
    }

    /// Ghi một hoạt động vào nhật ký; không bao giờ chứa chữ của ô mật khẩu
    /// vì kho hoạt động tự bỏ `text` của kiểu `secret`.
    pub(super) fn record_activity(&self, vm_id: &str, new: NewActivity, frame: Option<Vec<u8>>) {
        let Some(store) = &self.activities else {
            return;
        };
        let vm_id = vm_id.to_owned();
        let store = Arc::clone(store);
        drop(tokio::task::spawn_blocking(move || {
            if let Err(error) = store.add(&vm_id, new, frame.as_deref()) {
                eprintln!("windagent-runtime-host: api v4: vm activity: {error}");
            }
        }));
    }
}

/// Giữ dấu máy đang bận; bỏ khi xong.
pub(super) struct Busy<'a> {
    vm: &'a Vm,
    id: String,
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        let mut busy = self.vm.busy.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = busy.get_mut(&self.id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                busy.remove(&self.id);
            }
        }
    }
}

fn emit_status(bridge: &Bridge, status: &q::VmStatus) {
    bridge
        .hub
        .publish::<q::VmsTopic>(None, &q::VmsEvent::VmUpdated(status.clone()));
    bridge.hub.publish::<q::VmTopic>(
        Some(status.vm_id.as_str()),
        &q::VmEvent::Updated(status.clone()),
    );
}

fn emit_shared(bridge: &Bridge, status: &q::SharedVmStatus) {
    if status.state == q::VmState::Running {
        bridge.vm.ensure_measured(bridge, &status.name);
    }
    bridge
        .vm
        .publish_status(bridge, &shared::machine(bridge, status));
    bridge
        .hub
        .publish::<q::VmsTopic>(None, &q::VmsEvent::SharedUpdated(status.clone()));
    bridge.hub.publish::<q::VmTopic>(
        Some(&status.name),
        &q::VmEvent::SharedUpdated(status.clone()),
    );
}

fn unexpected_stop(old: q::VmState, new: q::VmState, intentional: bool) -> bool {
    old == q::VmState::Running
        && matches!(new, q::VmState::Stopped | q::VmState::Error)
        && !intentional
}

fn same_meaningful(old: &q::VmStatus, new: &q::VmStatus) -> bool {
    old.vm_id == new.vm_id
        && old.name == new.name
        && old.session_id == new.session_id
        && old.state == new.state
        && old.pid == new.pid
        && old.cpus == new.cpus
        && old.memory_mib == new.memory_mib
        && old.disk_gib == new.disk_gib
        && old.network == new.network
        && old.root == new.root
        && old.message == new.message
        && old.conflicts == new.conflicts
        && old.features == new.features
}

/// Bỏ qua các số luôn đổi (thời gian chạy, RAM và đĩa còn trống).
fn same_shared_meaningful(old: &q::SharedVmStatus, new: &q::SharedVmStatus) -> bool {
    old.name == new.name
        && old.state == new.state
        && old.pid == new.pid
        && old.processors == new.processors
        && old.online_processors == new.online_processors
        && old.memory_mib == new.memory_mib
        && old.disk_gib == new.disk_gib
        && old.template_state == new.template_state
        && old.template_version == new.template_version
        && old.disk_total_bytes == new.disk_total_bytes
        && old.mem_total_mib == new.mem_total_mib
        && old.sessions == new.sessions
        && old.message == new.message
}

pub fn register(router: &mut Router<Bridge>) {
    core::register(router);
    resources::register(router);
    misc::register(router);
    ops::register(router);
    display::register(router);
    shared::register(router);
}

/// One machine as the overview shows it: the user's computer first, then the
/// machines that are switched on.
pub(super) struct MachineLoadInfo {
    pub vm_id: Option<String>,
    pub name: String,
    pub cpu_ratio: f64,
    pub memory_used_mib: u64,
    pub memory_total_mib: u64,
}

const MIB: u64 = 1024 * 1024;

pub(super) async fn overview_machines(bridge: &Bridge) -> Vec<MachineLoadInfo> {
    let host = match bridge.vm.metrics.history("host", None).last().copied() {
        Some(sample) => MachineLoadInfo {
            vm_id: None,
            name: "Máy của bạn".to_string(),
            cpu_ratio: sample.cpu_ratio.unwrap_or(0.0).clamp(0.0, 1.0),
            memory_used_mib: sample.memory_used_bytes.unwrap_or(0) / MIB,
            memory_total_mib: sample.memory_total_bytes.unwrap_or(0) / MIB,
        },
        None => {
            use windagent_vm_metrics::Source as _;
            let reading = HostSource {
                root: bridge.state.profile_root.root().to_path_buf(),
            }
            .read()
            .await;
            let (used, total) = reading.map_or((0, 0), |reading| {
                (
                    reading.memory_used_bytes.unwrap_or(0) / MIB,
                    reading.memory_total_bytes.unwrap_or(0) / MIB,
                )
            });
            // The share needs two readings, so it stays 0 until then.
            MachineLoadInfo {
                vm_id: None,
                name: "Máy của bạn".to_string(),
                cpu_ratio: 0.0,
                memory_used_mib: used,
                memory_total_mib: total,
            }
        }
    };
    let mut machines: Vec<MachineLoadInfo> = {
        let snapshots = bridge
            .vm
            .snapshots
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        snapshots
            .values()
            .filter(|status| status.state == q::VmState::Running)
            .map(|status| MachineLoadInfo {
                vm_id: Some(status.vm_id.0.clone()),
                name: status
                    .name
                    .clone()
                    .unwrap_or_else(|| status.vm_id.0.clone()),
                cpu_ratio: (f64::from(status.cpu_percent_x100.unwrap_or(0)) / 10_000.0)
                    .clamp(0.0, 1.0),
                memory_used_mib: status.ram_bytes.map_or(0, |bytes| bytes.get() / MIB),
                memory_total_mib: status.memory_mib.map_or(0, |mib| mib.get()),
            })
            .collect()
    };
    machines.sort_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then_with(|| left.vm_id.cmp(&right.vm_id))
    });
    let mut out = Vec::with_capacity(machines.len() + 1);
    out.push(host);
    out.extend(machines);
    out
}

/// Bắt đầu các vòng nền: số liệu, nhật ký hoạt động và theo dõi máy đổi trạng thái.
pub fn spawn(bridge: Arc<Bridge>) {
    for machine in bridge.vm.machines.all() {
        bridge.vm.ensure_measured(&bridge, &machine.name);
    }
    tokio::spawn(metrics_relay(bridge.clone()));
    tokio::spawn(activity_relay(bridge.clone()));
    tokio::spawn(relay::output_relay(bridge.clone()));
    tokio::spawn(relay::sync_relay(bridge.clone()));
    tokio::spawn(watch(bridge));
}

async fn metrics_relay(bridge: Arc<Bridge>) {
    let mut rx = bridge.vm.metrics.subscribe();
    loop {
        tokio::select! {
            () = bridge.stop.cancelled() => break,
            sample = rx.recv() => match sample {
                Ok((key, sample)) => bridge.hub.publish::<q::VmTopic>(
                    Some(&key),
                    &q::VmEvent::Measured(sample_of(sample)),
                ),
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => break,
            },
        }
    }
}

async fn activity_relay(bridge: Arc<Bridge>) {
    let Some(store) = bridge.vm.activities.clone() else {
        return;
    };
    let mut rx = store.subscribe();
    loop {
        tokio::select! {
            () = bridge.stop.cancelled() => break,
            item = rx.recv() => match item {
                Ok((vm_id, activity)) => bridge.hub.publish::<q::VmTopic>(
                    Some(&vm_id),
                    &q::VmEvent::ActivityAdded(activity_of(activity)),
                ),
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => break,
            },
        }
    }
}

fn sample_of(sample: Sample) -> q::VmMetricSample {
    q::VmMetricSample {
        at_ms: SafeU64::new(sample.at_ms),
        cpu_ratio: sample.cpu_ratio,
        memory_used_bytes: sample.memory_used_bytes.map(SafeU64::new),
        memory_total_bytes: sample.memory_total_bytes.map(SafeU64::new),
        network_received_bytes_per_s: sample.network_received_bytes_per_s.map(SafeU64::new),
        network_sent_bytes_per_s: sample.network_sent_bytes_per_s.map(SafeU64::new),
        disk_used_bytes: sample.disk_used_bytes.map(SafeU64::new),
        disk_total_bytes: sample.disk_total_bytes.map(SafeU64::new),
    }
}

fn kind_of(kind: Kind) -> q::VmActivityKind {
    match kind {
        Kind::Click => q::VmActivityKind::Click,
        Kind::DoubleClick => q::VmActivityKind::DoubleClick,
        Kind::RightClick => q::VmActivityKind::RightClick,
        Kind::Type { .. } => q::VmActivityKind::TypeText,
        Kind::PressKey => q::VmActivityKind::PressKey,
        Kind::Hotkey => q::VmActivityKind::Hotkey,
        Kind::Scroll => q::VmActivityKind::Scroll,
        Kind::SetValue { .. } => q::VmActivityKind::SetValue,
        Kind::LaunchApp => q::VmActivityKind::LaunchApp,
        Kind::FocusWindow => q::VmActivityKind::FocusWindow,
        Kind::Observe => q::VmActivityKind::Observe,
        Kind::Screenshot => q::VmActivityKind::Screenshot,
        Kind::Command => q::VmActivityKind::Command,
    }
}

pub(super) fn activity_of(activity: Activity) -> q::VmActivity {
    q::VmActivity {
        activity_id: VmActivityId::from(activity.activity_id),
        at_ms: SafeU64::new(activity.at_ms),
        kind: kind_of(activity.kind),
        session_id: activity.session_id.into(),
        worker: activity.worker,
        summary: activity.summary,
        text: activity.text,
        x: activity.x,
        y: activity.y,
        screen_width: activity.screen_width,
        screen_height: activity.screen_height,
        frame: activity.frame.map(BlobId::from),
        ok: activity.ok,
        tool_call_id: activity.tool_call_id.map(Into::into),
        exec_id: activity.exec_id.map(ExecId::from),
        exit_code: activity.exit_code,
    }
}

/// Theo dõi trạng thái các máy và lệnh để phát sự kiện, báo máy tắt đột ngột.
async fn watch(bridge: Arc<Bridge>) {
    let mut ticks = interval(Duration::from_secs(2));
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut round = 0u32;
    loop {
        tokio::select! {
            () = bridge.stop.cancelled() => break,
            _ = ticks.tick() => {}
        }
        if !service_answers(&bridge.state) {
            continue;
        }
        round = round.wrapping_add(1);
        watch_machines(&bridge).await;
        watch_execs(&bridge).await;
        if round.is_multiple_of(3) {
            watch_shared(&bridge).await;
        }
    }
}

/// Theo dõi thì không tự khởi động dịch vụ, và lúc nó đang chạy lại thì không
/// tưởng nhầm là máy đã tắt.
fn service_answers(state: &HostState) -> bool {
    let services = state.services.iter();
    services
        .map(|service| service.status().borrow().clone())
        .find(|status| status.name == "vm")
        .is_none_or(|status| status.state == ServiceState::Running)
}

/// Phiên đang mở có máy ảo riêng trong bộ nhớ; không chạm đĩa.
fn watch_session_ids(bridge: &Bridge) -> Vec<String> {
    let sessions = bridge
        .state
        .sessions
        .read()
        .map(|sessions| sessions.values().cloned().collect::<Vec<_>>())
        .unwrap_or_default();
    sessions
        .into_iter()
        .filter(|actor| actor.session.vm_exec().is_some())
        .map(|actor| actor.session.id().as_str().to_owned())
        .collect()
}

/// Phiên đang mở có máy ảo của riêng nó.
pub(super) fn loaded_vm_sessions(bridge: &Bridge) -> Vec<(String, Option<String>, u64)> {
    let sessions = bridge
        .state
        .sessions
        .read()
        .map(|sessions| sessions.values().cloned().collect::<Vec<_>>())
        .unwrap_or_default();
    let mut out = Vec::new();
    for actor in sessions {
        if actor.session.vm_exec().is_none()
            || windagent_host_machines::vm::session::has_proxy_metadata(Path::new(
                actor.session.log_path(),
            ))
        {
            continue;
        }
        let id = actor.session.id().as_str().to_owned();
        let title = actor.session.title().ok().filter(|t| !t.is_empty());
        out.push((id, title, session_updated(&actor)));
    }
    out
}

/// Giờ sửa gần nhất của nhật ký phiên, thay vì giờ hiện tại.
fn session_updated(actor: &windagent_host_sessions::sessions::SessionActor) -> u64 {
    std::fs::metadata(actor.session.log_path())
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or_else(now, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

async fn watch_machines(bridge: &Bridge) {
    let deletions = bridge.vm.deletions();
    let mut ids: Vec<String> = bridge
        .vm
        .machines
        .all()
        .into_iter()
        .map(|machine| machine.name)
        .collect();
    ids.extend(watch_session_ids(bridge));
    let own = &bridge.state.vm.own;
    for id in ids {
        if bridge.vm.is_busy(&id) {
            continue;
        }
        let Ok(status) = core::status_of(bridge, &id).await else {
            continue;
        };
        if status.state == q::VmState::Running {
            let _ = own.clear_intentional_stop(id.as_str().into()).await;
        }
        if let Some(previous) = bridge.vm.publish_changed_status(bridge, &status, deletions)
            && let Some(old) = previous
            && unexpected_stop(
                old.state,
                status.state,
                own.take_intentional_stop(id.as_str().into())
                    .await
                    .unwrap_or(true),
            )
        {
            machine_failed(bridge, &status, "Máy ảo đã tắt đột ngột.");
        }
    }
}

async fn watch_shared(bridge: &Bridge) {
    let name = shared::name(bridge);
    if bridge.vm.is_busy(&name) {
        return;
    }
    let status: windagent_vm_api::AgentVmStatusResult = match vm_ops::shared::status(
        &bridge.state,
        windagent_vm_api::AgentVmStatusParams {
            name: Some(name.clone()),
        },
    )
    .await
    {
        Ok(status) => status,
        Err(_) => return,
    };
    let status = convert::shared(status);
    let shared = &bridge.state.vm.shared;
    if status.state == q::VmState::Running {
        let _ = shared.clear_intentional_stop(name.clone()).await;
    }
    if let Some(previous) = bridge.vm.publish_changed_shared(bridge, &status)
        && let Some(old) = previous
        && unexpected_stop(
            old.state,
            status.state,
            shared.take_intentional_stop(name).await.unwrap_or(true),
        )
    {
        machine_failed(
            bridge,
            &shared::machine(bridge, &status),
            "Máy ảo dùng chung đã tắt đột ngột.",
        );
    }
}

pub(super) fn machine_failed(bridge: &Bridge, status: &q::VmStatus, fallback: &str) {
    let body = status
        .message
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .unwrap_or(fallback);
    let name = status
        .name
        .as_deref()
        .or_else(|| status.session_id.as_ref().map(|id| id.as_str()))
        .unwrap_or(status.vm_id.as_str());
    notification::machine_error(
        bridge,
        status.vm_id.as_str(),
        &format!("Máy ảo gặp sự cố: {name}"),
        body,
    );
}

async fn watch_execs(bridge: &Bridge) {
    for id in watch_session_ids(bridge) {
        if bridge.vm.is_busy(&id) {
            continue;
        }
        let Ok(execs) = bridge.state.vm.own.execs(id.as_str().into()).await else {
            continue;
        };
        let mut current = HashMap::new();
        for exec in execs.into_iter().filter(typed_by_agent) {
            let info = convert::exec(&id, exec);
            current.insert(info.exec_id.0.clone(), info.clone());
            record_command(&bridge.vm, &id, &info);
        }
        {
            let mut recorded = bridge
                .vm
                .recorded
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            prune_recorded(&mut recorded, &id, &current);
        }
        let mut published = Vec::new();
        {
            let mut seen = bridge
                .vm
                .execs
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let previous = seen.entry(id.clone()).or_default();
            for (key, info) in &current {
                if previous.get(key) != Some(info) {
                    published.push(info.clone());
                }
            }
            *previous = current;
        }
        for info in published {
            bridge
                .hub
                .publish::<q::VmTopic>(Some(&id), &q::VmEvent::ExecUpdated(info));
        }
    }
}

/// Lời gọi của công cụ màn hình có dòng riêng trong nhật ký, không phải lệnh
/// để người dùng đọc.
pub(super) fn typed_by_agent(exec: &windagent_vm_api::VmExecInfo) -> bool {
    !windagent_tools_gui::gui::is_driver_command(&exec.command)
}

fn record_command(vm: &Vm, vm_id: &str, info: &q::VmExec) {
    if info.state != q::VmExecState::Exited {
        return;
    }
    let key = (vm_id.to_owned(), info.exec_id.0.clone());
    if !vm
        .recorded
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(key)
    {
        return;
    }
    vm.record_activity(vm_id, command_activity(vm_id, info), None);
}

fn command_activity(vm_id: &str, info: &q::VmExec) -> NewActivity {
    let _ = vm_id;
    NewActivity {
        at_ms: info.started_ms.get(),
        kind: Kind::Command,
        session_id: info.session_id.0.clone(),
        worker: None,
        summary: info.command.clone(),
        text: Some(info.command.clone()),
        x: None,
        y: None,
        screen_width: None,
        screen_height: None,
        ok: Some(info.exit_code == Some(0)),
        tool_call_id: info.tool_call_id.as_ref().map(|id| id.0.clone()),
        exec_id: Some(info.exec_id.0.clone()),
        exit_code: info.exit_code,
    }
}

fn prune_recorded(
    recorded: &mut HashSet<(String, String)>,
    vm_id: &str,
    current: &HashMap<String, q::VmExec>,
) {
    recorded.retain(|(vm, exec)| vm != vm_id || current.contains_key(exec));
}

/// Đọc số liệu của một máy, hoặc của host khi vắng.
pub(super) fn metrics_get(bridge: &Bridge, vm_id: Option<VmId>) -> q::VmMetricsGetResult {
    let key = vm_id.as_ref().map_or("host".to_owned(), |id| id.0.clone());
    let watermark = bridge.hub.watermark::<q::VmTopic>(Some(&key));
    if key != "host" {
        bridge.vm.ensure_measured(bridge, &key);
    }
    let samples = bridge
        .vm
        .metrics
        .history(&key, None)
        .into_iter()
        .map(sample_of)
        .collect();
    q::VmMetricsGetResult { samples, watermark }
}

/// Danh sách hoạt động của một máy, mới nhất trước.
pub(super) async fn activity_list(
    bridge: &Bridge,
    params: q::VmActivityListParams,
) -> Result<q::VmActivityListResult> {
    let vm_id = params.vm_id.0;
    let watermark = bridge.hub.watermark::<q::VmTopic>(Some(&vm_id));
    let Some(store) = bridge.vm.activities.clone() else {
        return Ok(q::VmActivityListResult {
            items: Vec::new(),
            next_cursor: None,
            watermark,
        });
    };
    let limit = u32::try_from(super::session::page_size(params.limit)).ok();
    let query = ActivityQuery {
        session_id: params.session_id.map(|id| id.0),
        worker: None,
        category: params.category.map(|category| match category {
            q::VmActivityCategory::Gui => Category::Gui,
            q::VmActivityCategory::Command => Category::Command,
        }),
        from_ms: None,
        to_ms: None,
        cursor: params.cursor.map(|cursor| cursor.0),
        limit,
    };
    let page = tokio::task::spawn_blocking(move || store.list(&vm_id, &query))
        .await
        .map_err(error::internal)?
        .map_err(|err| match err {
            windagent_vm_activity::Error::InvalidCursor => super::session::bad_cursor(),
            windagent_vm_activity::Error::InvalidLimit => {
                error::invalid("limit", "Số mục mỗi trang phải lớn hơn 0.")
            }
            other => error::internal(other),
        })?;
    Ok(q::VmActivityListResult {
        items: page.items.into_iter().map(activity_of).collect(),
        next_cursor: page.next_cursor.map(Cursor::from),
        watermark,
    })
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    fn test_vm(root: &Path) -> Vm {
        Vm {
            machines: Arc::new(store::Machines::open(root)),
            activities: None,
            metrics: Arc::new(Recorder::new(RecorderOptions::default())),
            measured: Mutex::new(HashSet::new()),
            snapshots: Mutex::new(HashMap::new()),
            deletions: AtomicU64::new(0),
            shared_snapshot: Mutex::new(None),
            busy: Mutex::new(HashMap::new()),
            execs: Mutex::new(HashMap::new()),
            recorded: Mutex::new(HashSet::new()),
            displays: Mutex::new(HashMap::new()),
            errors: Mutex::new(HashMap::new()),
        }
    }

    fn status(vm_id: &str) -> q::VmStatus {
        q::VmStatus {
            vm_id: vm_id.into(),
            name: Some(vm_id.to_owned()),
            session_id: None,
            state: q::VmState::Running,
            pid: Some(7),
            cpu_percent_x100: Some(100),
            ram_bytes: Some(SafeU64::new(100)),
            cpus: Some(2),
            memory_mib: Some(SafeU64::new(1024)),
            disk_gib: Some(SafeU64::new(4)),
            scratch_used_bytes: Some(SafeU64::new(100)),
            work_used_bytes: Some(SafeU64::new(100)),
            network: q::VmNetworkPreset::Default,
            root: false,
            message: None,
            conflicts: Vec::new(),
            features: Vec::new(),
        }
    }

    fn exec(state: q::VmExecState, exit_code: Option<i32>) -> q::VmExec {
        q::VmExec {
            exec_id: "e1".into(),
            session_id: "s1".into(),
            tool_call_id: None,
            command: "echo ok".to_owned(),
            cwd_guest: "/work".to_owned(),
            started_ms: SafeU64::new(5),
            state,
            stdin_open: false,
            exit_code,
            detached: false,
        }
    }

    #[test]
    fn measurements_alone_do_not_look_like_a_change() {
        let old = status("m");
        let mut measured = old.clone();
        measured.cpu_percent_x100 = Some(999);
        measured.ram_bytes = Some(SafeU64::new(999));
        measured.scratch_used_bytes = Some(SafeU64::new(999));
        measured.work_used_bytes = Some(SafeU64::new(999));
        assert!(same_meaningful(&old, &measured));
        let mut stopped = old.clone();
        stopped.state = q::VmState::Stopped;
        assert!(!same_meaningful(&old, &stopped));
        let mut pid = old.clone();
        pid.pid = Some(8);
        assert!(!same_meaningful(&old, &pid));
    }

    #[test]
    fn only_an_unplanned_stop_from_running_is_an_incident() {
        assert!(unexpected_stop(
            q::VmState::Running,
            q::VmState::Stopped,
            false
        ));
        assert!(unexpected_stop(
            q::VmState::Running,
            q::VmState::Error,
            false
        ));
        assert!(!unexpected_stop(
            q::VmState::Running,
            q::VmState::Stopped,
            true
        ));
        assert!(!unexpected_stop(
            q::VmState::Stopped,
            q::VmState::Stopped,
            false
        ));
    }

    #[test]
    fn busy_counts_commands_until_every_one_ends() {
        let tmp = tempfile::tempdir().expect("temp");
        let vm = test_vm(tmp.path());
        let first = vm.begin("m");
        let second = vm.begin("m");
        assert!(vm.is_busy("m"));
        drop(first);
        assert!(vm.is_busy("m"));
        drop(second);
        assert!(!vm.is_busy("m"));
    }

    #[test]
    fn a_status_read_before_a_deletion_does_not_bring_the_machine_back() {
        let tmp = tempfile::tempdir().expect("temp");
        let vm = test_vm(tmp.path());
        let mut snapshots = HashMap::from([("m".to_owned(), status("m"))]);
        let before = vm.deletions();
        let mut stale = status("m");
        stale.state = q::VmState::Stopped;

        let busy = vm.begin("m");
        vm.forget_status(&mut snapshots, "m");
        drop(busy);

        assert!(vm.keep_changed(&mut snapshots, &stale, before).is_none());
        assert!(snapshots.is_empty());
        let again = vm.deletions();
        assert!(vm.keep_changed(&mut snapshots, &stale, again).is_some());
    }

    #[test]
    fn measure_gate_marks_only_after_a_source_exists() {
        let measured = Mutex::new(HashSet::new());
        let called = Cell::new(0);
        assert!(!measured_gate(&measured, "late", false, || {
            called.set(called.get() + 1);
        }));
        assert_eq!(called.get(), 0);
        assert!(!measured.lock().expect("lock").contains("late"));
        assert!(measured_gate(&measured, "late", true, || {
            called.set(called.get() + 1);
        }));
        assert_eq!(called.get(), 1);
        assert!(!measured_gate(&measured, "late", true, || {
            called.set(called.get() + 1);
        }));
        assert_eq!(called.get(), 1);
        assert!(measured_gate(&measured, "gone", true, || {}));
        measured.lock().expect("lock").remove("gone");
        assert!(measured_gate(&measured, "gone", true, || {}));
    }

    #[test]
    fn commands_are_recorded_only_when_finished_and_forgotten_when_gone() {
        let tmp = tempfile::tempdir().expect("temp");
        let vm = test_vm(tmp.path());
        record_command(&vm, "m", &exec(q::VmExecState::Running, None));
        assert!(vm.recorded.lock().expect("lock").is_empty());
        record_command(&vm, "m", &exec(q::VmExecState::Exited, Some(0)));
        assert_eq!(vm.recorded.lock().expect("lock").len(), 1);
        record_command(&vm, "m", &exec(q::VmExecState::Exited, Some(0)));
        assert_eq!(vm.recorded.lock().expect("lock").len(), 1);
        let mut other_vm = exec(q::VmExecState::Running, None);
        record_command(&vm, "other", &other_vm);
        other_vm.state = q::VmExecState::Exited;
        record_command(&vm, "other", &other_vm);
        assert_eq!(vm.recorded.lock().expect("lock").len(), 2);
        let mut recorded = vm.recorded.lock().expect("lock").clone();
        let current = HashMap::new();
        prune_recorded(&mut recorded, "m", &current);
        assert!(!recorded.contains(&("m".to_owned(), "e1".to_owned())));
        assert!(recorded.contains(&("other".to_owned(), "e1".to_owned())));
        let activity = command_activity("m", &exec(q::VmExecState::Exited, Some(1)));
        assert_eq!(activity.ok, Some(false));
        assert_eq!(activity.exec_id.as_deref(), Some("e1"));
        assert_eq!(activity.exit_code, Some(1));
    }

    #[tokio::test]
    async fn host_cpu_ratio_is_between_zero_and_one_between_two_samples() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let stop = Arc::new(AtomicBool::new(false));
        let mut load = Vec::new();
        for _ in 0..2 {
            let stop = Arc::clone(&stop);
            load.push(std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    std::hint::black_box(());
                    std::hint::spin_loop();
                }
            }));
        }
        let tmp = tempfile::tempdir().expect("temp");
        let recorder = Arc::new(Recorder::new(RecorderOptions {
            interval: Duration::from_millis(100),
            ..RecorderOptions::default()
        }));
        recorder.add(
            "host",
            store::HostSource {
                root: tmp.path().to_path_buf(),
            },
        );
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        let ratio = loop {
            if let Some(sample) = recorder
                .history("host", None)
                .iter()
                .find(|sample| sample.cpu_ratio.is_some())
                .copied()
            {
                break sample.cpu_ratio.expect("ratio");
            }
            assert!(tokio::time::Instant::now() < deadline, "no host CPU ratio");
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        stop.store(true, Ordering::Relaxed);
        for thread in load {
            let _ = thread.join();
        }
        assert!(ratio > 0.0 && ratio <= 1.0, "host cpu_ratio {ratio}");
    }
}
