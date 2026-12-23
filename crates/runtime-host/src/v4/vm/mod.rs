//! `vm.*` và hai chủ đề `vms`, `vm:<vm_id>`.
//!
//! Máy ảo của phiên đi qua các handler v3 hiện có; máy đứng riêng do
//! `vm.create` tạo được lưu trong hồ sơ host và boot bằng `VmManager` như
//! mọi máy khác. Số liệu lấy từ `windagent-vm-metrics`, nhật ký hoạt động
//! lấy từ `windagent-vm-activity` với ảnh nằm trong object store.

pub(super) mod convert;
mod core;
mod display;
mod misc;
mod ops;
mod shared;
mod store;

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::broadcast;
use tokio::time::{Duration, MissedTickBehavior, interval};
use windagent_api_v4::ns::vm as q;
use windagent_api_v4::value::{BlobId, Cursor, ExecId, SafeU64, VmActivityId, VmId};
use windagent_protocol::v3 as p;
use windagent_rpc::Router;
use windagent_vm_activity::{
    Activity, ActivityStore, Category, Kind, NewActivity, Query as ActivityQuery,
};
use windagent_vm_metrics::{Recorder, RecorderOptions, Sample};

use super::{Bridge, Result, error, notification};
use crate::rpc::HostEvent;

pub(super) use self::convert::not_session;
use self::store::{
    HostSource, Machines, SessionSource, SharedSource, StandaloneSource, mark_measured, now,
    spec_of, standalone_key,
};

/// Dữ liệu của namespace máy ảo trong một tiến trình host.
pub struct Vm {
    pub(super) machines: Machines,
    pub(super) activities: Option<Arc<ActivityStore>>,
    pub(super) metrics: Arc<Recorder>,
    measured: Mutex<HashSet<String>>,
    /// Trạng thái đã phát gần nhất của từng máy.
    snapshots: Mutex<HashMap<String, q::VmStatus>>,
    shared_snapshot: Mutex<Option<q::SharedVmStatus>>,
    /// Máy đang có lệnh của người dùng chạy: bộ theo dõi không báo tắt đột ngột.
    busy: Mutex<HashSet<String>>,
    /// Lệnh đã thấy của từng máy, để phát `exec.updated` khi đổi.
    execs: Mutex<HashMap<String, HashMap<String, q::VmExec>>>,
    /// Lệnh đã ghi vào nhật ký hoạt động.
    recorded: Mutex<HashSet<String>>,
    /// Trạng thái màn hình đã phát gần nhất.
    pub(super) displays: Mutex<HashMap<String, q::VmDisplayStatus>>,
    /// Lỗi gần nhất của máy khi khởi động hỏng.
    errors: Mutex<HashMap<String, String>>,
}

impl Vm {
    pub fn open(state: &crate::state::HostState) -> io::Result<Self> {
        let root = state.profile_root.root();
        let machines = Machines::open(root);
        let activities = Some(store::open_activities(state)?);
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
            shared_snapshot: Mutex::new(None),
            busy: Mutex::new(HashSet::new()),
            execs: Mutex::new(HashMap::new()),
            recorded: Mutex::new(HashSet::new()),
            displays: Mutex::new(HashMap::new()),
            errors: Mutex::new(HashMap::new()),
        })
    }

    pub(super) fn begin(&self, id: &str) -> Busy<'_> {
        self.busy
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id.to_owned());
        Busy {
            vm: self,
            id: id.to_owned(),
        }
    }

    fn is_busy(&self, id: &str) -> bool {
        self.busy
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(id)
    }

    pub(super) fn ensure_measured(&self, bridge: &Bridge, vm_id: &str) {
        if vm_id == "host" || !mark_measured(&self.measured, vm_id) {
            return;
        }
        if let Some(machine) = self.machines.find(vm_id) {
            self.metrics.add(
                vm_id,
                StandaloneSource {
                    manager: Arc::clone(bridge.state.vm.manager()),
                    key: standalone_key(&machine.name),
                    spec: spec_of(&machine),
                },
            );
            return;
        }
        let session = vm_id.to_owned().into();
        if bridge.state.session(&session).is_some()
            || bridge
                .state
                .vm
                .manager()
                .record(vm_id)
                .ok()
                .flatten()
                .is_some()
        {
            self.metrics.add(
                vm_id,
                SessionSource {
                    state: Arc::clone(&bridge.state),
                    session_id: vm_id.to_owned(),
                },
            );
        } else if shared::is_machine_name(&bridge.state, vm_id) {
            self.metrics.add(
                vm_id,
                SharedSource {
                    state: Arc::clone(&bridge.state),
                    name: vm_id.to_owned(),
                },
            );
        }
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

    pub(super) fn snapshot(&self, vm_id: &str) -> Option<q::VmStatus> {
        self.snapshots
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(vm_id)
            .cloned()
    }

    pub(super) fn remember(&self, status: &q::VmStatus) {
        self.snapshots
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(status.vm_id.0.clone(), status.clone());
    }

    pub(super) fn publish_status(&self, bridge: &Bridge, status: &q::VmStatus) {
        self.remember(status);
        bridge
            .hub
            .publish::<q::VmsTopic>(None, &q::VmsEvent::VmUpdated(status.clone()));
        bridge.hub.publish::<q::VmTopic>(
            Some(status.vm_id.as_str()),
            &q::VmEvent::Updated(status.clone()),
        );
    }

    pub(super) fn publish_deleted(&self, bridge: &Bridge, vm_id: &str) {
        self.snapshots
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(vm_id);
        bridge.hub.publish::<q::VmsTopic>(
            None,
            &q::VmsEvent::VmDeleted {
                vm_id: vm_id.into(),
            },
        );
        bridge.hub.invalidate::<q::VmTopic>(Some(vm_id));
    }

    pub(super) fn shared_snapshot(&self) -> Option<q::SharedVmStatus> {
        self.shared_snapshot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub(super) fn publish_shared(&self, bridge: &Bridge, status: &q::SharedVmStatus) {
        *self
            .shared_snapshot
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(status.clone());
        bridge
            .hub
            .publish::<q::VmsTopic>(None, &q::VmsEvent::SharedUpdated(status.clone()));
        bridge.hub.publish::<q::VmTopic>(
            Some(&status.name),
            &q::VmEvent::SharedUpdated(status.clone()),
        );
    }

    pub(super) fn publish_template(&self, bridge: &Bridge, template: &q::VmTemplate) {
        bridge
            .hub
            .publish::<q::VmsTopic>(None, &q::VmsEvent::GuiTemplateUpdated(template.clone()));
    }

    pub(super) fn publish_display(&self, bridge: &Bridge, status: &q::VmDisplayStatus) {
        let prev = self
            .displays
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(status.vm_id.0.clone(), status.clone());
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
        self.vm
            .busy
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.id);
    }
}

pub fn register(router: &mut Router<Bridge>) {
    core::register(router);
    misc::register(router);
    ops::register(router);
    display::register(router);
    shared::register(router);
}

pub fn project(_bridge: &Bridge, _event: &HostEvent) {}

/// Bắt đầu các vòng nền: số liệu, nhật ký hoạt động và theo dõi máy đổi trạng thái.
pub fn spawn(bridge: Arc<Bridge>) {
    for machine in bridge.vm.machines.all() {
        bridge.vm.ensure_measured(&bridge, &machine.name);
    }
    tokio::spawn(metrics_relay(bridge.clone()));
    tokio::spawn(activity_relay(bridge.clone()));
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
    }
}

/// Theo dõi trạng thái các máy và lệnh để phát sự kiện, báo máy tắt đột ngột.
async fn watch(bridge: Arc<Bridge>) {
    let mut ticks = interval(Duration::from_millis(800));
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut round = 0u32;
    loop {
        tokio::select! {
            () = bridge.stop.cancelled() => break,
            _ = ticks.tick() => {}
        }
        round = round.wrapping_add(1);
        watch_machines(&bridge).await;
        watch_execs(&bridge).await;
        if round.is_multiple_of(5) {
            watch_shared(&bridge).await;
        }
    }
}

pub(super) fn loaded_vm_sessions(bridge: &Bridge) -> Vec<(String, Option<String>, u64)> {
    let sessions = bridge
        .state
        .sessions
        .read()
        .map(|sessions| sessions.values().cloned().collect::<Vec<_>>())
        .unwrap_or_default();
    let mut out = Vec::new();
    for actor in sessions {
        let id = actor.session.id().as_str().to_owned();
        let has_record = bridge
            .state
            .vm
            .manager()
            .record(&id)
            .ok()
            .flatten()
            .is_some();
        let proxy = Path::new(actor.session.log_path());
        if actor.session.vm_exec().is_none()
            && !has_record
            && !crate::vm_session::has_proxy_metadata(proxy)
        {
            continue;
        }
        let title = actor.session.title().ok().filter(|t| !t.is_empty());
        out.push((id, title, session_updated(&actor)));
    }
    out
}

fn session_updated(actor: &crate::actors::SessionActor) -> u64 {
    let _ = actor;
    now()
}

async fn watch_machines(bridge: &Bridge) {
    let mut ids: Vec<String> = bridge
        .vm
        .machines
        .all()
        .into_iter()
        .map(|machine| machine.name)
        .collect();
    ids.extend(loaded_vm_sessions(bridge).into_iter().map(|(id, _, _)| id));
    for id in ids {
        if bridge.vm.is_busy(&id) {
            continue;
        }
        let Ok(status) = core::status_of(bridge, &id).await else {
            continue;
        };
        let previous = bridge.vm.snapshot(&id);
        if previous.as_ref() == Some(&status) {
            continue;
        }
        bridge.vm.publish_status(bridge, &status);
        if let Some(old) = previous
            && old.state == q::VmState::Running
            && matches!(status.state, q::VmState::Stopped | q::VmState::Error)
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
    let status: p::AgentVmStatusResult = match bridge
        .v3("agent_vm/status", &serde_json::json!({ "name": name }))
        .await
    {
        Ok(status) => status,
        Err(_) => return,
    };
    let status = convert::shared(status);
    let previous = bridge.vm.shared_snapshot();
    if previous.as_ref() == Some(&status) {
        return;
    }
    bridge.vm.publish_shared(bridge, &status);
    if let Some(old) = previous
        && old.state == q::VmState::Running
        && matches!(status.state, q::VmState::Stopped | q::VmState::Error)
    {
        let fake = q::VmStatus {
            vm_id: status.name.clone().into(),
            name: Some(status.name.clone()),
            session_id: None,
            state: status.state,
            pid: None,
            cpu_percent_x100: None,
            ram_bytes: None,
            cpus: Some(status.processors),
            memory_mib: Some(status.memory_mib),
            disk_gib: Some(SafeU64::new(u64::from(status.disk_gib))),
            scratch_used_bytes: None,
            work_used_bytes: None,
            network: q::VmNetworkPreset::Default,
            root: false,
            message: status.message.clone(),
            conflicts: Vec::new(),
            features: Vec::new(),
        };
        machine_failed(bridge, &fake, "Máy ảo dùng chung đã tắt đột ngột.");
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
    let sessions = loaded_vm_sessions(bridge);
    for (id, _, _) in sessions {
        if bridge.vm.is_busy(&id) {
            continue;
        }
        let execs = bridge.state.vm.list_execs_all(&id).await;
        let mut current = HashMap::new();
        for exec in execs {
            let info = convert::exec(&id, exec);
            let key = info.exec_id.0.clone();
            current.insert(key.clone(), info.clone());
            record_command(bridge, &id, &info);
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

fn record_command(bridge: &Bridge, vm_id: &str, info: &q::VmExec) {
    let id = info.exec_id.0.clone();
    if !bridge
        .vm
        .recorded
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(id.clone())
    {
        return;
    }
    bridge.vm.record_activity(
        vm_id,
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
            ok: (info.state == q::VmExecState::Exited).then_some(info.exit_code == Some(0)),
            tool_call_id: info.tool_call_id.as_ref().map(|id| id.0.clone()),
            exec_id: Some(id),
        },
        None,
    );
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
