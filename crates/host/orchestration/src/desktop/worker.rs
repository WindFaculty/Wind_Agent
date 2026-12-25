//! Desktop control for orchestration workers: the host side of
//! `desktop_observe` / `desktop_act`.
//!
//! - Every action goes through [`assess_worker`].
//! - Reading an application needs one human approval per Run and executable.
//! - One holder at a time (a worker or the assistant); Esc twice revokes it.
//! - Before acting, the window and the element are read again and compared
//!   with what the model (and the person) saw.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
use windagent_desktop_api::{AxSnapshot, DesktopControl, ElementInfo, InputEvent, WindowInfo};
use windagent_policy::Action;
use windagent_tools_gui::desktop::{
    DesktopActParams, DesktopCall, DesktopOperation, DesktopService, OBSERVE_BYTES,
};
use windagent_types::SessionId;

use windagent_assistant::decide::DecisionEngine;
use windagent_assistant::gate::{Verdict, WorkerOp, assess_worker, is_blocked_app};

const STOPPED_BY_PERSON: &str = "Người dùng đã dừng khẩn cấp (Esc hai lần).";
const STOPPED_WITH_SERVICE: &str = "Đã dừng: dịch vụ điều khiển máy tính đã dừng.";
const SNAPSHOT_TTL: Duration = Duration::from_secs(60);
const MAX_ELEMENTS: usize = 400;
const MAX_VALUE_CHARS: usize = 2_000;
/// Chromium and Electron may only build their tree once a client asks.
const EMPTY_TREE_RETRY: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ElementOp {
    Invoke,
    SetValue(String),
    Focus,
}

/// Everything that touches the real desktop; tests replace it.
pub trait DesktopBackend: Send + Sync + 'static {
    fn windows<'a>(&'a self) -> BoxFuture<'a, Vec<WindowInfo>>;
    fn window<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<WindowInfo, String>>;
    fn process_path<'a>(&'a self, pid: u32) -> BoxFuture<'a, Option<String>>;
    /// Process of the app shown inside a frame window (Store apps).
    fn hosted_pid<'a>(&'a self, hwnd: usize) -> BoxFuture<'a, Option<u32>>;
    fn read_tree<'a>(&'a self, window_id: &'a str) -> BoxFuture<'a, Result<AxSnapshot, String>>;
    fn act<'a>(
        &'a self,
        snapshot_id: &'a str,
        index: u32,
        op: &'a ElementOp,
    ) -> BoxFuture<'a, Result<(), String>>;
    fn open<'a>(&'a self, target: &'a str) -> BoxFuture<'a, Result<String, String>>;
    /// Calls `on_stop` when the person presses the stop key, or when nothing
    /// watches for it any more.
    fn watch_stop<'a>(
        &'a self,
        on_stop: Box<dyn Fn(InputEvent) + Send>,
    ) -> BoxFuture<'a, Result<Box<dyn Send>, String>>;
}

/// The desktop of the machine, wherever it is measured and driven.
pub struct SharedDesktop(pub Arc<dyn DesktopControl>);

impl DesktopBackend for SharedDesktop {
    fn windows<'a>(&'a self) -> BoxFuture<'a, Vec<WindowInfo>> {
        self.0.windows()
    }

    fn window<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<WindowInfo, String>> {
        self.0.window(id)
    }

    fn process_path<'a>(&'a self, pid: u32) -> BoxFuture<'a, Option<String>> {
        self.0.process_path(pid)
    }

    fn hosted_pid<'a>(&'a self, hwnd: usize) -> BoxFuture<'a, Option<u32>> {
        self.0.hosted_pid(hwnd)
    }

    fn read_tree<'a>(&'a self, window_id: &'a str) -> BoxFuture<'a, Result<AxSnapshot, String>> {
        self.0.read_ax(window_id, MAX_ELEMENTS)
    }

    fn act<'a>(
        &'a self,
        snapshot_id: &'a str,
        index: u32,
        op: &'a ElementOp,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            match op {
                ElementOp::Invoke => self.0.invoke(snapshot_id, index).await,
                ElementOp::SetValue(text) => self.0.set_value(snapshot_id, index, text).await,
                ElementOp::Focus => self.0.focus_element(snapshot_id, index).await,
            }
            .map(|_| ())
        })
    }

    fn open<'a>(&'a self, target: &'a str) -> BoxFuture<'a, Result<String, String>> {
        self.0.open(target)
    }

    fn watch_stop<'a>(
        &'a self,
        on_stop: Box<dyn Fn(InputEvent) + Send>,
    ) -> BoxFuture<'a, Result<Box<dyn Send>, String>> {
        Box::pin(async move {
            let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
            let monitor = self.0.watch_input(events).await?;
            // Ordinary keyboard and mouse use does not stop a background worker.
            tokio::spawn(async move {
                while let Some(event) = received.recv().await {
                    if matches!(event, InputEvent::EmergencyStop | InputEvent::MonitorLost) {
                        on_stop(event);
                    }
                }
            });
            Ok(monitor)
        })
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Identity {
    id: String,
    pid: u32,
    path: String,
    title: String,
}

#[derive(Clone)]
struct Held {
    id: String,
    window: Identity,
    tree: AxSnapshot,
    taken: Instant,
}

struct Member {
    run: String,
    cancel: CancellationToken,
    stopped: CancellationToken,
    /// Why `stopped` was cancelled.
    why_stopped: &'static str,
    snapshot: Option<Held>,
}

enum Holder {
    Worker(SessionId),
    Assistant(u32),
}

#[derive(Default)]
struct Inner {
    members: HashMap<SessionId, Member>,
    /// Run id to the executables whose content a person allowed to be read.
    approved: HashMap<String, HashSet<String>>,
    holder: Option<Holder>,
    monitor: Option<Watch>,
    snapshots_taken: u64,
}

struct Watch {
    _handle: Box<dyn Send>,
    stopped: Arc<Mutex<Option<&'static str>>>,
}

/// Host-wide owner of worker desktop access.
pub struct WorkerDesktop {
    me: Weak<WorkerDesktop>,
    backend: Arc<dyn DesktopBackend>,
    inner: Mutex<Inner>,
}

/// Membership of one worker session; dropping it returns the lease.
pub struct WorkerDesktopGuard {
    desktop: Arc<WorkerDesktop>,
    session: SessionId,
}

impl Drop for WorkerDesktopGuard {
    fn drop(&mut self) {
        self.desktop.unregister(&self.session);
    }
}

/// The assistant's hold on the desktop while one of its tasks runs.
pub struct AssistantDesktopGuard(Arc<WorkerDesktop>);

impl Drop for AssistantDesktopGuard {
    fn drop(&mut self) {
        let mut inner = self.0.lock();
        if let Some(Holder::Assistant(count)) = &mut inner.holder {
            *count -= 1;
            if *count == 0 {
                inner.holder = None;
            }
        }
    }
}

/// What one `desktop_act` needs, computed from the held snapshot.
struct ActPlan {
    approval: Option<Action>,
    held: Option<(Held, ElementInfo, ElementOp)>,
}

impl WorkerDesktop {
    #[must_use]
    pub fn new(backend: Arc<dyn DesktopBackend>) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            me: me.clone(),
            backend,
            inner: Mutex::default(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Lets `session` use the desktop tools. `cancel` ends the worker on an
    /// emergency stop.
    pub fn register(
        self: &Arc<Self>,
        session: SessionId,
        run: String,
        cancel: CancellationToken,
    ) -> WorkerDesktopGuard {
        self.lock().members.insert(
            session.clone(),
            Member {
                run,
                cancel,
                stopped: CancellationToken::new(),
                why_stopped: STOPPED_BY_PERSON,
                snapshot: None,
            },
        );
        WorkerDesktopGuard {
            desktop: Arc::clone(self),
            session,
        }
    }

    fn unregister(&self, session: &SessionId) {
        let monitor = {
            let mut inner = self.lock();
            inner.members.remove(session);
            release(&mut inner, session)
        };
        drop(monitor);
    }

    /// The assistant takes the desktop; refused while a worker holds it.
    pub fn assistant_claim(self: &Arc<Self>) -> Result<AssistantDesktopGuard, String> {
        let mut inner = self.lock();
        match &mut inner.holder {
            Some(Holder::Worker(_)) => {
                return Err(
                    "Một worker đang điều khiển máy. Hãy dừng worker đó (Esc hai lần) trước."
                        .to_string(),
                );
            }
            Some(Holder::Assistant(count)) => *count += 1,
            None => inner.holder = Some(Holder::Assistant(1)),
        }
        Ok(AssistantDesktopGuard(Arc::clone(self)))
    }

    /// Esc twice: the holding worker loses the desktop and its turn ends.
    pub fn emergency_stop(&self) {
        self.stop_holder(STOPPED_BY_PERSON, None);
    }

    fn stop_holder(&self, why: &'static str, source: Option<&Arc<Mutex<Option<&'static str>>>>) {
        let monitor = {
            let mut inner = self.lock();
            if let Some(source) = source
                && !inner
                    .monitor
                    .as_ref()
                    .is_some_and(|watch| Arc::ptr_eq(&watch.stopped, source))
            {
                return;
            }
            let Some(Holder::Worker(session)) = &inner.holder else {
                return;
            };
            let session = session.clone();
            if let Some(member) = inner.members.get_mut(&session) {
                member.snapshot = None;
                member.why_stopped = why;
                member.stopped.cancel();
                member.cancel.cancel();
            }
            release(&mut inner, &session)
        };
        drop(monitor);
    }

    fn busy(&self, inner: &Inner, session: &SessionId) -> Result<(), String> {
        let member = inner
            .members
            .get(session)
            .ok_or_else(|| "Phiên này không được dùng công cụ desktop.".to_string())?;
        if member.stopped.is_cancelled() {
            return Err(member.why_stopped.to_string());
        }
        match &inner.holder {
            Some(Holder::Worker(holder)) if holder != session => {
                Err("Worker khác đang điều khiển máy; thử lại sau.".to_string())
            }
            Some(Holder::Assistant(_)) => {
                Err("Trợ lý đang điều khiển máy; thử lại sau.".to_string())
            }
            _ => Ok(()),
        }
    }

    async fn acquire(&self, session: &SessionId) -> Result<(), String> {
        {
            let inner = self.lock();
            self.busy(&inner, session)?;
            if inner.holder.is_some() {
                return Ok(());
            }
        }
        // Without a working stop key nothing is allowed to run.
        let me = self.me.clone();
        let stopped = Arc::new(Mutex::new(None));
        let source = Arc::clone(&stopped);
        let monitor = self
            .backend
            .watch_stop(Box::new(move |event| {
                let reason = match event {
                    InputEvent::MonitorLost => STOPPED_WITH_SERVICE,
                    _ => STOPPED_BY_PERSON,
                };
                *source.lock().unwrap_or_else(PoisonError::into_inner) = Some(reason);
                if let Some(desktop) = me.upgrade() {
                    desktop.stop_holder(reason, Some(&source));
                }
            }))
            .await?;
        let mut inner = self.lock();
        self.busy(&inner, session)?;
        if inner.holder.is_none() {
            if let Some(reason) = *stopped.lock().unwrap_or_else(PoisonError::into_inner) {
                return Err(reason.to_string());
            }
            inner.holder = Some(Holder::Worker(session.clone()));
            inner.monitor = Some(Watch {
                _handle: monitor,
                stopped,
            });
        }
        Ok(())
    }

    fn is_approved(&self, session: &SessionId, path: &str) -> bool {
        let inner = self.lock();
        inner
            .members
            .get(session)
            .and_then(|member| inner.approved.get(&member.run))
            .is_some_and(|paths| paths.contains(&path.to_lowercase()))
    }

    fn approve(&self, session: &SessionId, path: &str) {
        let mut inner = self.lock();
        if let Some(run) = inner.members.get(session).map(|member| member.run.clone()) {
            inner
                .approved
                .entry(run)
                .or_default()
                .insert(path.to_lowercase());
        }
    }

    /// The window and its executable, refused when it is in the blocked group
    /// or cannot be identified.
    async fn usable_window(&self, info: &WindowInfo) -> Result<Identity, String> {
        const BLOCKED: &str = "Cửa sổ này thuộc nhóm bị chặn; không đọc hay thao tác được.";
        let mut pid = info.pid;
        let mut path = self
            .backend
            .process_path(pid)
            .await
            .ok_or_else(|| BLOCKED.to_string())?;
        // Store apps share one frame process; identify the app behind it, or
        // refuse.
        if is_frame_host(&path) {
            pid = self
                .backend
                .hosted_pid(info.hwnd)
                .await
                .ok_or_else(|| BLOCKED.to_string())?;
            path = self
                .backend
                .process_path(pid)
                .await
                .filter(|path| !is_frame_host(path))
                .ok_or_else(|| BLOCKED.to_string())?;
        }
        if pid == std::process::id() || is_blocked_app(&path, &info.title) {
            return Err(BLOCKED.to_string());
        }
        Ok(Identity {
            id: info.id.clone(),
            pid,
            path,
            title: info.title.clone(),
        })
    }

    async fn window(&self, id: &str) -> Result<Identity, String> {
        let info = self
            .backend
            .window(id)
            .await
            .map_err(|_| "Không tìm thấy cửa sổ; hãy liệt kê lại.".to_string())?;
        self.usable_window(&info).await
    }

    async fn list_windows(&self, session: &SessionId) -> String {
        let mut text = String::from(
            "Cửa sổ đang mở (ứng dụng chưa được duyệt đọc chỉ hiện tên tiến trình):\n",
        );
        for info in self.backend.windows().await {
            let Ok(window) = self.usable_window(&info).await else {
                continue;
            };
            let mut line = format!("{} | {}", window.id, clean(&file_name(&window.path), 60));
            if self.is_approved(session, &window.path) {
                line.push_str(&format!(" | {}", clean(&window.title, 100)));
            }
            if text.len() + line.len() + 1 > OBSERVE_BYTES {
                text.push_str("[đã cắt bớt danh sách]\n");
                break;
            }
            text.push_str(&line);
            text.push('\n');
        }
        text
    }

    async fn observe(&self, session: &SessionId, window: Identity) -> Result<String, String> {
        self.acquire(session).await?;
        let mut tree = self.backend.read_tree(&window.id).await?;
        if !has_usable_element(&tree) {
            tokio::time::sleep(EMPTY_TREE_RETRY).await;
            tree = self.backend.read_tree(&window.id).await?;
        }
        let exe = file_name(&window.path);
        if !has_usable_element(&tree) {
            return Ok(format!(
                "status: no_accessible_tree\nỨng dụng {exe} không có cây phần tử dùng được. \
                 Hãy dùng tệp, CLI hoặc MCP của ứng dụng, công cụ browser_* nếu là trang web, \
                 hoặc hỏi người dùng qua orch_ask. Không đoán tọa độ."
            ));
        }
        let id = {
            let mut inner = self.lock();
            inner.snapshots_taken += 1;
            let id = format!("s{}", inner.snapshots_taken);
            let member = inner
                .members
                .get_mut(session)
                .ok_or_else(|| "Phiên này không được dùng công cụ desktop.".to_string())?;
            member.snapshot = Some(Held {
                id: id.clone(),
                window: window.clone(),
                tree: tree.clone(),
                taken: Instant::now(),
            });
            id
        };
        let header = format!(
            "snapshot: {id}\nwindow: {} | {exe} | {}\n",
            window.id,
            clean(&window.title, 100)
        );
        Ok(render_tree(header, &tree))
    }

    async fn plan_act(
        &self,
        session: &SessionId,
        params: &DesktopActParams,
    ) -> Result<ActPlan, String> {
        {
            let inner = self.lock();
            self.busy(&inner, session)?;
        }
        // Local rules only: element names never leave the machine for this.
        let engine = DecisionEngine::local();
        if params.action == DesktopOperation::Open {
            let app = open_target_name(params.app.as_deref())?;
            return match assess_worker(&engine, &app, WorkerOp::Open, 0, "", false).await {
                Verdict::Deny { reason } => Err(reason),
                _ => Ok(ActPlan {
                    approval: Some(desktop_action(&app, "mở ứng dụng", String::new())),
                    held: None,
                }),
            };
        }
        let held = self
            .lock()
            .members
            .get(session)
            .and_then(|member| member.snapshot.clone())
            .filter(|held| params.snapshot.as_deref() == Some(held.id.as_str()))
            .ok_or_else(|| "Snapshot không còn hiệu lực; gọi desktop_observe lại.".to_string())?;
        if self.window(&held.window.id).await? != held.window {
            return Err("Cửa sổ đã đổi; gọi desktop_observe lại.".to_string());
        }
        let element = params
            .element
            .and_then(|index| held.tree.elements.iter().find(|item| item.index == index))
            .cloned()
            .ok_or_else(|| "Không có phần tử này trong snapshot.".to_string())?;
        if !element.enabled {
            return Err("Phần tử đang bị vô hiệu hóa.".to_string());
        }
        let text = params.text.clone().unwrap_or_default();
        let (op, gate_op, pattern, verb) = match params.action {
            DesktopOperation::Invoke => (ElementOp::Invoke, WorkerOp::Invoke, "invoke", "bấm"),
            DesktopOperation::Focus => (ElementOp::Focus, WorkerOp::Focus, "focus", "focus"),
            DesktopOperation::SetValue => {
                if params.text.is_none() || text.chars().count() > MAX_VALUE_CHARS {
                    return Err(format!(
                        "set_value cần text tối đa {MAX_VALUE_CHARS} ký tự."
                    ));
                }
                (
                    ElementOp::SetValue(text.clone()),
                    WorkerOp::SetValue(&text),
                    "value",
                    "nhập",
                )
            }
            DesktopOperation::Open => unreachable!("handled above"),
        };
        if !element.patterns.iter().any(|item| item == pattern) {
            return Err(format!("Phần tử không hỗ trợ thao tác {pattern}."));
        }
        let verdict = assess_worker(
            &engine,
            &held.window.path,
            gate_op,
            element.index,
            &element.name,
            element.is_password,
        )
        .await;
        let approval = match verdict {
            Verdict::Deny { reason } => return Err(reason),
            Verdict::Allow => None,
            Verdict::Confirm { .. } => {
                let (nth, _) = position(&held.tree, &element);
                let mut target = format!(
                    "{} · {} \"{}\" (thứ {})",
                    held.window.id,
                    element.role,
                    clean(&element.name, 100),
                    nth + 1
                );
                if let ElementOp::SetValue(value) = &op {
                    // The person sees what is typed; the hash binds all of it.
                    let shown = if element.is_password {
                        "(ẩn)".to_string()
                    } else {
                        format!("\"{}\"", clean(value, 300))
                    };
                    target.push_str(&format!(" ← {shown} [sha {}]", short_hash(value)));
                }
                let text = static_text(&held.tree);
                target.push_str(&format!(" [nội dung {}]", short_hash(&text)));
                let notice = format!(
                    "Cửa sổ \"{}\": {}",
                    clean(&held.window.title, 100),
                    clean(&text, 200)
                );
                Some(Action::DesktopControl {
                    app: held.window.path.clone(),
                    operation: verb.to_string(),
                    target,
                    notice,
                    sensitive: true,
                })
            }
        };
        Ok(ActPlan {
            approval,
            held: Some((held, element, op)),
        })
    }

    async fn act(
        &self,
        session: &SessionId,
        params: &DesktopActParams,
        approved: Option<&Action>,
    ) -> Result<String, String> {
        const CHANGED: &str =
            "Phần tử hoặc cửa sổ đã khác lúc được duyệt; đã hủy. Gọi desktop_observe lại.";
        let plan = self.plan_act(session, params).await?;
        if let Some(required) = &plan.approval
            && approved != Some(required)
        {
            return Err(CHANGED.to_string());
        }
        self.acquire(session).await?;
        let Some((held, element, op)) = plan.held else {
            let app = open_target_name(params.app.as_deref())?;
            return self.backend.open(&app).await;
        };
        // Time spent waiting for a person does not expire the snapshot; the
        // comparison below is what protects an approved action.
        if approved.is_none() && held.taken.elapsed() > SNAPSHOT_TTL {
            return Err("Snapshot đã quá 60 giây; gọi desktop_observe lại.".to_string());
        }
        // One action per snapshot, whatever happens next.
        if let Some(member) = self.lock().members.get_mut(session) {
            member.snapshot = None;
        }
        let fresh = self.backend.read_tree(&held.window.id).await?;
        let (nth, count) = position(&held.tree, &element);
        let matching: Vec<&ElementInfo> = fresh
            .elements
            .iter()
            .filter(|item| same_element(item, &element))
            .collect();
        let target = matching
            .get(nth)
            .filter(|item| matching.len() == count && item.enabled)
            .ok_or_else(|| CHANGED.to_string())?;
        // The person approved against this text.
        if approved.is_some() && static_text(&fresh) != static_text(&held.tree) {
            return Err(CHANGED.to_string());
        }
        if self.window(&held.window.id).await? != held.window {
            return Err(CHANGED.to_string());
        }
        let stopped = self.stopped(session);
        if stopped.is_cancelled() {
            let why = self
                .lock()
                .members
                .get(session)
                .map_or(STOPPED_BY_PERSON, |member| member.why_stopped);
            return Err(why.to_string());
        }
        let (snapshot, index) = (fresh.snapshot_id.clone(), target.index);
        self.backend.act(&snapshot, index, &op).await?;
        Ok("Đã thực hiện. Gọi desktop_observe để xem kết quả.".to_string())
    }
}

/// Returns the lease of `session`, handing back the monitor to drop outside
/// the lock.
fn release(inner: &mut Inner, session: &SessionId) -> Option<Watch> {
    if matches!(&inner.holder, Some(Holder::Worker(holder)) if holder == session) {
        inner.holder = None;
        return inner.monitor.take();
    }
    None
}

impl DesktopService for WorkerDesktop {
    fn plan<'a>(
        &'a self,
        session: &'a SessionId,
        model: &'a str,
        call: &'a DesktopCall,
    ) -> BoxFuture<'a, Result<Option<Action>, String>> {
        Box::pin(async move {
            {
                let inner = self.lock();
                self.busy(&inner, session)?;
            }
            match call {
                DesktopCall::Observe { window: None } => Ok(None),
                DesktopCall::Observe { window: Some(id) } => {
                    let window = self.window(id).await?;
                    Ok((!self.is_approved(session, &window.path))
                        .then(|| observe_action(&window.path, model)))
                }
                DesktopCall::Act(params) => Ok(self.plan_act(session, params).await?.approval),
            }
        })
    }

    fn execute<'a>(
        &'a self,
        session: &'a SessionId,
        call: &'a DesktopCall,
        approved: Option<&'a Action>,
    ) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(async move {
            {
                let inner = self.lock();
                self.busy(&inner, session)?;
            }
            match call {
                DesktopCall::Observe { window: None } => Ok(self.list_windows(session).await),
                DesktopCall::Observe { window: Some(id) } => {
                    let window = self.window(id).await?;
                    if !self.is_approved(session, &window.path) {
                        // The approval must name this very executable.
                        if !matches!(approved, Some(Action::DesktopControl { app, .. }) if *app == window.path)
                        {
                            return Err("Chưa được duyệt đọc ứng dụng này; gọi lại.".to_string());
                        }
                        self.approve(session, &window.path);
                    }
                    self.observe(session, window).await
                }
                DesktopCall::Act(params) => self.act(session, params, approved).await,
            }
        })
    }

    fn stopped(&self, session: &SessionId) -> CancellationToken {
        self.lock()
            .members
            .get(session)
            .map(|member| member.stopped.clone())
            .unwrap_or_default()
    }

    fn stop_reason(&self, session: &SessionId) -> &'static str {
        self.lock()
            .members
            .get(session)
            .map_or(STOPPED_BY_PERSON, |member| member.why_stopped)
    }
}

fn desktop_action(app: &str, operation: &str, target: String) -> Action {
    Action::DesktopControl {
        app: app.to_string(),
        operation: operation.to_string(),
        target,
        notice: String::new(),
        sensitive: true,
    }
}

fn observe_action(app: &str, model: &str) -> Action {
    Action::DesktopControl {
        app: app.to_string(),
        operation: "đọc cửa sổ".to_string(),
        target: String::new(),
        notice: format!("Nội dung cửa sổ của ứng dụng này sẽ được gửi tới model {model}."),
        sensitive: true,
    }
}

/// An application name or path for `open`; URLs and shell verbs are refused.
fn open_target_name(app: Option<&str>) -> Result<String, String> {
    let app = app.unwrap_or_default().trim();
    let drive = app.as_bytes().get(1) == Some(&b':');
    let colons = app.matches(':').count();
    if app.is_empty()
        || app.chars().count() > 260
        || app.chars().any(char::is_control)
        || colons > usize::from(drive)
        || app.to_lowercase().starts_with("www.")
    {
        return Err("app phải là tên hoặc đường dẫn ứng dụng, không phải địa chỉ web.".to_string());
    }
    // `open` starts applications only: a script or document would run outside
    // the `run_command` rules.
    let file = file_name(app).to_lowercase();
    if file.contains('.') && !file.ends_with(".exe") {
        return Err(
            "app chỉ nhận ứng dụng (.exe hoặc tên), không nhận tệp hay script.".to_string(),
        );
    }
    if is_blocked_app(app, "") {
        return Err("Ứng dụng này thuộc nhóm bị chặn.".to_string());
    }
    Ok(app.to_string())
}

fn same_element(a: &ElementInfo, b: &ElementInfo) -> bool {
    a.role == b.role && a.name == b.name && a.is_password == b.is_password
}

/// Position of `element` among the elements that look the same, and how many
/// there are.
fn position(tree: &AxSnapshot, element: &ElementInfo) -> (usize, usize) {
    let same: Vec<u32> = tree
        .elements
        .iter()
        .filter(|item| same_element(item, element))
        .map(|item| item.index)
        .collect();
    let nth = same
        .iter()
        .position(|index| *index == element.index)
        .unwrap_or_default();
    (nth, same.len())
}

/// Title-bar buttons exist even for windows that draw everything themselves.
fn has_usable_element(tree: &AxSnapshot) -> bool {
    const FRAME: &[&str] = &[
        "minimize",
        "maximize",
        "restore",
        "close",
        "system",
        "thu nhỏ",
        "phóng to",
        "đóng",
        "khôi phục",
        "hệ thống",
    ];
    tree.elements.iter().any(|item| {
        !item.patterns.is_empty()
            && (!item.name.is_empty() || matches!(item.role.as_str(), "edit" | "document"))
            && !FRAME.contains(&item.name.to_lowercase().as_str())
    })
}

/// Actionable elements are kept first when the tree does not fit; the rest is
/// dropped, not stored.
fn render_tree(header: String, tree: &AxSnapshot) -> String {
    let lines: Vec<String> = tree
        .elements
        .iter()
        .map(|item| {
            let mut line = format!(
                "#{} {} \"{}\"",
                item.index,
                item.role,
                clean(&item.name, 100)
            );
            if !item.patterns.is_empty() {
                line.push_str(&format!(" [{}]", item.patterns.join(",")));
            }
            if let Some(value) = item.value.as_ref().filter(|_| !item.is_password) {
                line.push_str(&format!(" = \"{}\"", clean(value, 200)));
            }
            if item.is_password {
                line.push_str(" (mật khẩu)");
            }
            if !item.enabled {
                line.push_str(" (vô hiệu)");
            }
            line
        })
        .collect();
    let mut order: Vec<usize> = (0..lines.len()).collect();
    order.sort_by_key(|&at| tree.elements[at].patterns.is_empty());
    let room = OBSERVE_BYTES.saturating_sub(header.len() + 100);
    let mut used = 0;
    let mut kept = vec![false; lines.len()];
    for at in order {
        if used + lines[at].len() < room {
            used += lines[at].len() + 1;
            kept[at] = true;
        }
    }
    let mut text = header;
    for (line, keep) in lines.iter().zip(&kept) {
        if *keep {
            text.push_str(line);
            text.push('\n');
        }
    }
    let dropped = kept.iter().filter(|keep| !**keep).count();
    if dropped > 0 || tree.truncated {
        text.push_str(&format!(
            "[đã cắt {dropped} phần tử{}]\n",
            if tree.truncated {
                "; cây còn dài hơn giới hạn đọc"
            } else {
                ""
            }
        ));
    }
    text
}

/// One line of screen text: no control characters, at most `max` characters.
fn clean(text: &str, max: usize) -> String {
    let mut out: String = text
        .chars()
        .take(max)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if text.chars().count() > max {
        out.push('…');
    }
    out
}

fn is_frame_host(path: &str) -> bool {
    file_name(path).eq_ignore_ascii_case("ApplicationFrameHost.exe")
}

/// Title and static text of a window: what a confirmation button refers to.
fn static_text(tree: &AxSnapshot) -> String {
    tree.elements
        .iter()
        .filter(|item| item.role == "text" && !item.name.trim().is_empty())
        .map(|item| item.name.trim())
        .collect::<Vec<_>>()
        .join(" · ")
}

fn file_name(path: &str) -> String {
    path.rsplit(['\\', '/']).next().unwrap_or(path).to_string()
}

fn short_hash(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .take(6)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use windagent_company_api::AutonomyLevel;
    use windagent_policy::{Rules, auto_mode_block, evaluate};
    use windagent_policy_api::PermissionCategory;

    use super::*;
    use windagent_assistant::gate::asks_to_confirm;
    use windagent_policy::ask::{ApprovalScope, approval_scope};
    use windagent_policy::company::{AutonomyRoute, autonomy_route, company_pending_ask};

    const TITLE: &str = "BÍ-MẬT kế hoạch.txt - Notes";
    const BODY: &str = "BÍ-MẬT nội dung";
    const NOTES: &str = r"C:\Apps\notes.exe";

    type OnStop = Box<dyn Fn(InputEvent) + Send>;

    #[derive(Default)]
    struct Fake {
        windows: Mutex<Vec<(WindowInfo, String)>>,
        elements: Mutex<Vec<ElementInfo>>,
        reads: AtomicUsize,
        acts: Mutex<Vec<(u32, ElementOp)>>,
        opened: Mutex<Vec<String>>,
        hosted: Mutex<HashMap<usize, u32>>,
        hosted_paths: Mutex<HashMap<u32, String>>,
        stop: Mutex<Option<OnStop>>,
        watching: Arc<AtomicUsize>,
    }

    struct Watch(Arc<AtomicUsize>);

    impl Drop for Watch {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }

    impl DesktopBackend for Arc<Fake> {
        fn windows<'a>(&'a self) -> BoxFuture<'a, Vec<WindowInfo>> {
            Box::pin(async move {
                self.windows
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|(info, _)| info.clone())
                    .collect()
            })
        }
        fn window<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<WindowInfo, String>> {
            Box::pin(async move {
                DesktopBackend::windows(self)
                    .await
                    .into_iter()
                    .find(|info| info.id == id)
                    .ok_or_else(|| "missing".to_string())
            })
        }
        fn hosted_pid<'a>(&'a self, hwnd: usize) -> BoxFuture<'a, Option<u32>> {
            Box::pin(async move { self.hosted.lock().unwrap().get(&hwnd).copied() })
        }
        fn process_path<'a>(&'a self, pid: u32) -> BoxFuture<'a, Option<String>> {
            Box::pin(async move {
                if let Some(path) = self.hosted_paths.lock().unwrap().get(&pid) {
                    return Some(path.clone());
                }
                self.windows
                    .lock()
                    .unwrap()
                    .iter()
                    .find(|(info, _)| info.pid == pid)
                    .map(|(_, path)| path.clone())
            })
        }
        fn read_tree<'a>(
            &'a self,
            window_id: &'a str,
        ) -> BoxFuture<'a, Result<AxSnapshot, String>> {
            Box::pin(async move {
                let read = self.reads.fetch_add(1, Ordering::SeqCst);
                Ok(AxSnapshot {
                    snapshot_id: format!("ax{read}"),
                    window_id: window_id.to_string(),
                    app_name: "notes".into(),
                    elements: self.elements.lock().unwrap().clone(),
                    truncated: false,
                })
            })
        }
        fn act<'a>(
            &'a self,
            _snapshot_id: &'a str,
            index: u32,
            op: &'a ElementOp,
        ) -> BoxFuture<'a, Result<(), String>> {
            Box::pin(async move {
                self.acts.lock().unwrap().push((index, op.clone()));
                Ok(())
            })
        }
        fn open<'a>(&'a self, target: &'a str) -> BoxFuture<'a, Result<String, String>> {
            Box::pin(async move {
                self.opened.lock().unwrap().push(target.to_string());
                Ok("Đã mở.".into())
            })
        }
        fn watch_stop<'a>(
            &'a self,
            on_stop: Box<dyn Fn(InputEvent) + Send>,
        ) -> BoxFuture<'a, Result<Box<dyn Send>, String>> {
            Box::pin(async move {
                *self.stop.lock().unwrap() = Some(on_stop);
                self.watching.fetch_add(1, Ordering::SeqCst);
                Ok(Box::new(Watch(Arc::clone(&self.watching))) as Box<dyn Send>)
            })
        }
    }

    fn element(index: u32, role: &str, name: &str, patterns: &[&str]) -> ElementInfo {
        ElementInfo {
            index,
            role: role.into(),
            name: name.into(),
            value: None,
            bounds: Default::default(),
            enabled: true,
            is_password: false,
            focused: false,
            patterns: patterns.iter().map(|item| item.to_string()).collect(),
        }
    }

    fn add_window(fake: &Fake, hwnd: usize, title: &str, path: &str) {
        let info = WindowInfo {
            id: format!("window:{hwnd}"),
            hwnd,
            title: title.into(),
            pid: 4_000_000 + hwnd as u32,
            process_name: file_name(path),
            rect: element(1, "x", "x", &[]).bounds,
            is_foreground: false,
        };
        fake.windows.lock().unwrap().push((info, path.to_string()));
    }

    fn setup() -> (Arc<Fake>, Arc<WorkerDesktop>, SessionId, WorkerDesktopGuard) {
        let fake = Arc::new(Fake::default());
        add_window(&fake, 1, TITLE, NOTES);
        let mut field = element(2, "edit", "Nội dung", &["value", "focus"]);
        field.value = Some(BODY.into());
        *fake.elements.lock().unwrap() =
            vec![element(1, "button", "Định dạng", &["invoke"]), field];
        let desktop = WorkerDesktop::new(Arc::new(Arc::clone(&fake)));
        let session = SessionId::from("worker-1".to_string());
        let guard = desktop.register(session.clone(), "run-1".into(), CancellationToken::new());
        (fake, desktop, session, guard)
    }

    fn observe_call() -> DesktopCall {
        DesktopCall::Observe {
            window: Some("window:1".into()),
        }
    }

    fn invoke(snapshot: &str, element: u32) -> DesktopCall {
        DesktopCall::Act(DesktopActParams {
            action: DesktopOperation::Invoke,
            snapshot: Some(snapshot.into()),
            element: Some(element),
            text: None,
            app: None,
        })
    }

    fn open(app: &str) -> DesktopCall {
        DesktopCall::Act(DesktopActParams {
            action: DesktopOperation::Open,
            snapshot: None,
            element: None,
            text: None,
            app: Some(app.into()),
        })
    }

    async fn call(
        desktop: &WorkerDesktop,
        session: &SessionId,
        call: &DesktopCall,
    ) -> Result<String, String> {
        let approval = desktop.plan(session, "mock/model", call).await?;
        desktop.execute(session, call, approval.as_ref()).await
    }

    #[tokio::test]
    async fn nothing_leaks_before_the_application_is_approved() {
        let (fake, desktop, session, guard) = setup();
        let list = DesktopCall::Observe { window: None };
        let listed = call(&desktop, &session, &list).await.unwrap();
        assert!(listed.contains("window:1 | notes.exe"), "{listed}");
        assert!(!listed.contains("BÍ-MẬT"), "{listed}");

        let approval = desktop
            .plan(&session, "mock/model", &observe_call())
            .await
            .unwrap()
            .expect("first read asks");
        let text = format!("{approval:?}");
        assert!(
            text.contains("mock/model") && text.contains("notes.exe"),
            "{text}"
        );
        assert!(!text.contains("BÍ-MẬT"), "{text}");

        // Denied: the tool never calls execute; calling it without the
        // approval must still give nothing away.
        let error = desktop
            .execute(&session, &observe_call(), None)
            .await
            .unwrap_err();
        assert!(!error.contains("BÍ-MẬT"), "{error}");
        assert_eq!(fake.reads.load(Ordering::SeqCst), 0);
        assert!(
            !call(&desktop, &session, &list)
                .await
                .unwrap()
                .contains("BÍ-MẬT")
        );

        // Approved: read, remembered for this Run only.
        let shown = desktop
            .execute(&session, &observe_call(), Some(&approval))
            .await
            .unwrap();
        assert!(shown.contains(BODY), "{shown}");
        assert!(
            desktop
                .plan(&session, "m", &observe_call())
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            call(&desktop, &session, &list)
                .await
                .unwrap()
                .contains(TITLE)
        );
        let other = SessionId::from("worker-2".to_string());
        let _other = desktop.register(other.clone(), "run-2".into(), CancellationToken::new());
        drop(guard);
        assert!(
            desktop
                .plan(&other, "m", &observe_call())
                .await
                .unwrap()
                .is_some()
        );
    }

    #[tokio::test]
    async fn renamed_element_cancels_an_approved_action() {
        let (fake, desktop, session, _guard) = setup();
        fake.elements
            .lock()
            .unwrap()
            .push(element(3, "button", "Gửi", &["invoke"]));
        call(&desktop, &session, &observe_call()).await.unwrap();
        let act = invoke("s1", 3);
        let approval = desktop
            .plan(&session, "m", &act)
            .await
            .unwrap()
            .expect("asks");

        fake.elements.lock().unwrap()[2].name = "Xóa tất cả".into();
        let error = desktop
            .execute(&session, &act, Some(&approval))
            .await
            .unwrap_err();
        assert!(error.contains("đã khác"), "{error}");
        assert!(fake.acts.lock().unwrap().is_empty());
        // One action per snapshot.
        assert!(desktop.plan(&session, "m", &act).await.is_err());
    }

    #[tokio::test]
    async fn safe_actions_run_and_risky_ones_need_the_approval() {
        let (fake, desktop, session, _guard) = setup();
        fake.elements
            .lock()
            .unwrap()
            .push(element(3, "button", "Gửi", &["invoke"]));
        call(&desktop, &session, &observe_call()).await.unwrap();
        assert!(
            desktop
                .execute(&session, &invoke("s1", 3), None)
                .await
                .is_err()
        );
        call(&desktop, &session, &invoke("s1", 1)).await.unwrap();
        assert_eq!(*fake.acts.lock().unwrap(), [(1, ElementOp::Invoke)]);

        assert!(
            desktop
                .plan(&session, "m", &open("notepad"))
                .await
                .unwrap()
                .is_some()
        );
        for refused in [
            "https://example.com",
            "ms-settings:",
            "keepass.exe",
            r"C:\work\a.bat",
            "x.ps1",
            "",
        ] {
            assert!(
                desktop.plan(&session, "m", &open(refused)).await.is_err(),
                "{refused}"
            );
        }
        assert!(
            desktop
                .execute(&session, &open("notepad"), None)
                .await
                .is_err()
        );
        assert!(fake.opened.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn blocked_windows_are_refused_without_a_question() {
        let (fake, desktop, session, _guard) = setup();
        add_window(&fake, 2, "BÍ-MẬT vault", r"C:\Apps\KeePass.exe");
        add_window(
            &fake,
            3,
            "BÍ-MẬT consent",
            r"C:\Windows\System32\consent.exe",
        );
        add_window(&fake, 4, "BÍ-MẬT duyệt", r"C:\Apps\windagent-desktop.exe");
        for hwnd in 2..=4 {
            let observe = DesktopCall::Observe {
                window: Some(format!("window:{hwnd}")),
            };
            let error = desktop.plan(&session, "m", &observe).await.unwrap_err();
            assert!(!error.contains("BÍ-MẬT"), "{error}");
            assert!(desktop.execute(&session, &observe, None).await.is_err());
        }
        let listed = call(&desktop, &session, &DesktopCall::Observe { window: None })
            .await
            .unwrap();
        assert!(
            !listed.contains("window:2") && !listed.contains("KeePass"),
            "{listed}"
        );
        assert_eq!(fake.reads.load(Ordering::SeqCst), 0);
    }

    /// A Store app: the window belongs to the frame host, the app is `pid`.
    fn add_store_window(fake: &Fake, hwnd: usize, title: &str, hosted: Option<(u32, &str)>) {
        add_window(
            fake,
            hwnd,
            title,
            r"C:\Windows\System32\ApplicationFrameHost.exe",
        );
        if let Some((pid, path)) = hosted {
            fake.hosted.lock().unwrap().insert(hwnd, pid);
            fake.hosted_paths.lock().unwrap().insert(pid, path.into());
        }
    }

    fn read(hwnd: usize) -> DesktopCall {
        DesktopCall::Observe {
            window: Some(format!("window:{hwnd}")),
        }
    }

    #[tokio::test]
    async fn store_apps_are_told_apart_behind_the_frame_host() {
        let (fake, desktop, session, _guard) = setup();
        add_store_window(
            &fake,
            5,
            "Máy tính",
            Some((51, r"C:\Store\CalculatorApp.exe")),
        );
        add_store_window(
            &fake,
            6,
            "BÍ-MẬT thư",
            Some((61, r"C:\Store\HxOutlook.exe")),
        );
        add_store_window(
            &fake,
            7,
            "BÍ-MẬT Sécurité Windows",
            Some((71, r"C:\Sys\SecHealthUI.exe")),
        );
        add_store_window(&fake, 8, "BÍ-MẬT không rõ", None);

        call(&desktop, &session, &read(5)).await.unwrap();
        let ask = desktop
            .plan(&session, "m", &read(6))
            .await
            .unwrap()
            .expect("mail asks");
        assert!(format!("{ask:?}").contains("HxOutlook.exe"), "{ask:?}");
        assert!(desktop.execute(&session, &read(6), None).await.is_err());
        for hwnd in [7, 8] {
            assert!(desktop.plan(&session, "m", &read(hwnd)).await.is_err());
            assert!(desktop.execute(&session, &read(hwnd), None).await.is_err());
        }
        let listed = call(&desktop, &session, &DesktopCall::Observe { window: None })
            .await
            .unwrap();
        assert!(listed.contains("window:6 | HxOutlook.exe"), "{listed}");
        assert!(
            !listed.contains("window:7") && !listed.contains("window:8"),
            "{listed}"
        );
        assert!(
            !listed.contains("ApplicationFrameHost") && !listed.contains("BÍ-MẬT thư"),
            "{listed}"
        );
    }

    #[tokio::test]
    async fn confirming_a_dialog_shows_and_rechecks_what_it_says() {
        for button in ["OK", "Có"] {
            let (fake, desktop, session, _guard) = setup();
            *fake.elements.lock().unwrap() = vec![
                element(1, "text", "Xóa 12 tệp?", &[]),
                element(2, "button", button, &["invoke"]),
            ];
            call(&desktop, &session, &observe_call()).await.unwrap();
            let act = invoke("s1", 2);
            let approval = desktop
                .plan(&session, "m", &act)
                .await
                .unwrap()
                .expect(button);
            let text = format!("{approval:?}");
            assert!(
                text.contains("Xóa 12 tệp?") && text.contains("Notes"),
                "{text}"
            );

            fake.elements.lock().unwrap()[0].name = "Xóa 900 tệp?".into();
            let error = desktop
                .execute(&session, &act, Some(&approval))
                .await
                .unwrap_err();
            assert!(error.contains("đã khác"), "{error}");
            assert!(fake.acts.lock().unwrap().is_empty());

            call(&desktop, &session, &observe_call()).await.unwrap();
            let act = invoke("s2", 2);
            let again = desktop
                .plan(&session, "m", &act)
                .await
                .unwrap()
                .expect(button);
            assert_ne!(again, approval);
            desktop.execute(&session, &act, Some(&again)).await.unwrap();
            assert_eq!(fake.acts.lock().unwrap().len(), 1);
        }
    }

    #[test]
    fn confirmation_words_match_whole_words_only() {
        for name in [
            "OK",
            "&Yes",
            "O&K",
            "Có",
            "CÓ, TIẾP TỤC",
            "Đồng ý",
            "Run anyway",
            "Shut down",
            "Tắt máy",
            "Co\u{301}",
        ] {
            assert!(asks_to_confirm(name), "{name}");
        }
        for name in [
            "Book",
            "Runtime",
            "Yesterday",
            "Cookie",
            "Co",
            "Cột",
            "Công cụ",
            "Tắt",
            "Down",
            "Định dạng",
        ] {
            assert!(!asks_to_confirm(name), "{name}");
        }
    }

    #[tokio::test]
    async fn lease_is_exclusive_and_released_on_drop_or_emergency_stop() {
        let (fake, desktop, session, guard) = setup();
        let other = SessionId::from("worker-2".to_string());
        let cancel = CancellationToken::new();
        let _other = desktop.register(other.clone(), "run-1".into(), cancel.clone());
        call(&desktop, &session, &observe_call()).await.unwrap();
        assert!(call(&desktop, &other, &observe_call()).await.is_err());
        assert!(desktop.assistant_claim().is_err());

        // Worker ends, fails or is stopped: its guard is dropped.
        drop(guard);
        assert_eq!(fake.watching.load(Ordering::SeqCst), 0);
        call(&desktop, &other, &observe_call()).await.unwrap();

        (fake.stop.lock().unwrap().take().expect("watching"))(InputEvent::EmergencyStop);
        assert!(cancel.is_cancelled() && desktop.stopped(&other).is_cancelled());
        assert_eq!(fake.watching.load(Ordering::SeqCst), 0);
        assert!(call(&desktop, &other, &observe_call()).await.is_err());

        let _assistant = desktop.assistant_claim().expect("free again");
        let third = SessionId::from("worker-3".to_string());
        let _third = desktop.register(third.clone(), "run-1".into(), CancellationToken::new());
        assert!(call(&desktop, &third, &observe_call()).await.is_err());
    }

    #[tokio::test]
    async fn an_app_without_a_tree_says_so() {
        let (fake, desktop, session, _guard) = setup();
        *fake.elements.lock().unwrap() = vec![element(1, "button", "Close", &["invoke"])];
        let text = call(&desktop, &session, &observe_call()).await.unwrap();
        assert!(text.starts_with("status: no_accessible_tree"), "{text}");
        assert_eq!(fake.reads.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_large_tree_keeps_actionable_elements_within_the_budget() {
        let mut elements: Vec<ElementInfo> = (1..=300)
            .map(|index| element(index, "text", &"x".repeat(80), &[]))
            .collect();
        elements.push(element(301, "button", "Nút cuối", &["invoke"]));
        let tree = AxSnapshot {
            snapshot_id: "a".into(),
            window_id: "window:1".into(),
            app_name: "notes".into(),
            elements,
            truncated: false,
        };
        let text = render_tree("snapshot: s1\n".into(), &tree);
        assert!(text.len() <= OBSERVE_BYTES, "{}", text.len());
        assert!(
            text.contains("Nút cuối") && text.contains("đã cắt"),
            "{text}"
        );
    }

    #[test]
    fn only_a_person_can_approve_desktop_control() {
        let action = observe_action(NOTES, "mock/model");
        let decision = evaluate(&action, &Rules::default());
        assert!(matches!(
            decision,
            windagent_policy::Decision::Ask {
                category: PermissionCategory::DesktopControl,
                ..
            }
        ));
        // Auto mode refuses it rather than asking its model.
        assert!(auto_mode_block(&action).is_some());
        let root = windagent_policy::CanonicalPath::new(r"C:\work");
        let scope = approval_scope(&action, &decision, std::path::Path::new(root.as_str()));
        assert!(matches!(scope, ApprovalScope::HumanOnly(_)), "{scope:?}");
        let ask = company_pending_ask(
            &action,
            &decision,
            &root,
            &serde_json::json!({}),
            "desktop_observe",
            &[],
            &[],
        )
        .unwrap()
        .expect("asks");
        for autonomy in [
            AutonomyLevel::AskAlways,
            AutonomyLevel::AutoInsidePolicy,
            AutonomyLevel::Unsupervised,
        ] {
            assert!(matches!(
                autonomy_route(autonomy, &ask.scope, true),
                AutonomyRoute::HumanOnly { .. }
            ));
        }
    }

    #[tokio::test]
    async fn worker_gate_is_stricter_than_the_assistant_gate() {
        let engine = DecisionEngine::local();
        let check = async |exe: &str, op: WorkerOp<'_>, name: &str| {
            assess_worker(&engine, exe, op, 1, name, false).await
        };
        assert_eq!(
            check(NOTES, WorkerOp::Invoke, "Định dạng").await,
            Verdict::Allow
        );
        assert!(matches!(
            check(r"C:\x\cmd.exe", WorkerOp::SetValue("dir"), "Input").await,
            Verdict::Deny { .. }
        ));
        for (exe, op, name) in [
            (NOTES, WorkerOp::Invoke, ""),
            (NOTES, WorkerOp::Invoke, "Gửi"),
            (NOTES, WorkerOp::Invoke, "Cancel subscription"),
            (NOTES, WorkerOp::Focus, "Nội dung"),
            (NOTES, WorkerOp::Open, ""),
            (r"C:\x\msedge.exe", WorkerOp::Invoke, "Trang chủ"),
        ] {
            assert!(
                matches!(check(exe, op, name).await, Verdict::Confirm { .. }),
                "{exe} {op:?} {name}"
            );
        }
    }
}
