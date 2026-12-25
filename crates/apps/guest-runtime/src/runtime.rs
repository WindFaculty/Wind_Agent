//! Điều phối một phiên agent duy nhất bên trong `windagent-guest-runtime`
//! (ADR-G7-005).
//!
//! Bố cục thư mục phiên dưới `--root <dir>`:
//! - `<root>/work`: workspace của phiên.
//! - `<root>/home`: `HOME`, profile WindAgent ở `<root>/home/.windagent`.
//! - `<root>/journal`: log phiên JSONL (`<sid>.jsonl`) và nhật ký RPC
//!   (`rpc_events.jsonl`).

use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use windagent_toolset::BuiltinTools as _;

use futures_util::future::BoxFuture;
use tokio::sync::{Mutex, mpsc};
use tokio::task::JoinHandle;
use windagent_agent::session::{Session, SessionLoadParams, SessionParams};
use windagent_agent_api::GuiStep;
use windagent_agent_api::error::SessionError;
use windagent_agent_api::guest::{
    GUEST_CONTENT_CHUNK_BYTES, GUEST_RUNTIME_PROTOCOL_VERSION, GuestActivity, GuestAgentSettings,
    GuestChangesExportParams, GuestChangesExportResult, GuestContentReadParams,
    GuestContentReadResult, GuestContextFile, GuestEventsSinceParams, GuestEventsSinceResult,
    GuestGatewayConfig, GuestGatewayProtocol, GuestGatewayRotateParams, GuestGatewayRotateResult,
    GuestGuiLeaseHolder, GuestGuiLeaseParams, GuestGuiLeaseResult, GuestInitializeParams,
    GuestInitializeResult, GuestNoticeLevel, GuestPingResult, GuestSessionSetGuiParams,
    GuestSessionSetGuiResult, GuestSessionSetModeParams, GuestSessionSetModeResult,
    GuestSessionSetModelParams, GuestSessionSetModelResult, GuestShutdownResult,
    GuestTurnCancelParams, GuestTurnCancelResult, GuestTurnPauseParams, GuestTurnPauseResult,
    GuestTurnStartParams, GuestTurnStartResult, GuestTurnSteerParams, GuestTurnSteerResult,
    HUMAN_CONTROLS_REASON, NOTIFY_ACTIVITY, NOTIFY_CHANGES_CHUNK, NOTIFY_SESSION_UPDATE,
    NOTIFY_WORKSPACE_UPDATE,
};
use windagent_agent_api::guest_worker::{
    GuestHostReplyParams, GuestHostReplyResult, GuestWorkerBindParams, GuestWorkerBindResult,
};
use windagent_agent_api::sink::{UpdateSink, WorkspaceSink};
use windagent_agent_api::tool::ToolRegistry;
use windagent_agent_api::tool::session::GuiRecorder;
use windagent_audit::{AuditKind, AuditLog};
use windagent_disk::{ObjectStore, ProfileRoot, Sha256Hex};
use windagent_gateway::{
    CatalogModel, CredentialSource, Gateway, MemoryCredentials, NoopUsageSink, Provider,
    ReasoningReplay,
};
use windagent_gateway_api::{AuthKind, Protocol};
use windagent_policy::Rules;
use windagent_redaction::register_secret;
use windagent_session_api::log::SessionKind;
use windagent_session_api::{ContentBlock, ModeSource, SessionUpdateNotification};
use windagent_types::{ModelId, ModelRef, ProviderId, SafeU64, SessionId, WorkspaceId};
use windagent_workspace::registry::WorkspaceRegistry;
use windagent_workspace_api::WorkspaceUpdate;

use crate::journal::EventJournal;
use crate::transport::{
    ERR_ALREADY_INITIALIZED, ERR_BUSY, ERR_NOT_FOUND, ERR_NOT_INITIALIZED, RpcError, RpcWriter,
};
use crate::worker::HostCalls;

const PKG_NAME: &str = env!("CARGO_PKG_NAME");
const PKG_VERSION: &str = env!("CARGO_PKG_VERSION");
const GUEST_PROVIDER_ID: &str = "guest-gateway";
const GRACEFUL_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

struct GuestUpdateSink {
    journal: Arc<EventJournal>,
    writer: Arc<RpcWriter>,
}

impl UpdateSink for GuestUpdateSink {
    fn send<'a>(&'a self, notification: SessionUpdateNotification) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            // Ghi vào journal TRƯỚC khi phát ra stdout (ADR-G7-005).
            match self.journal.record_session_update(notification) {
                Ok(recorded) => {
                    if let Err(error) = self.writer.notify(NOTIFY_SESSION_UPDATE, &recorded).await {
                        eprintln!(
                            "windagent-guest-runtime: không gửi được session/update ra stdout: {error}"
                        );
                    }
                }
                Err(error) => {
                    eprintln!("windagent-guest-runtime: ghi journal session/update lỗi: {error}");
                    self.writer
                        .notice(
                            GuestNoticeLevel::Error,
                            format!("Không ghi được nhật ký sự kiện phiên: {error}"),
                        )
                        .await;
                }
            }
        })
    }
}

struct GuestWorkspaceSink {
    workspace_id: WorkspaceId,
    journal: Arc<EventJournal>,
    writer: Arc<RpcWriter>,
}

impl WorkspaceSink for GuestWorkspaceSink {
    fn send<'a>(&'a self, update: WorkspaceUpdate) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            match self
                .journal
                .record_workspace_update(self.workspace_id.clone(), update)
            {
                Ok(recorded) => {
                    if let Err(error) = self.writer.notify(NOTIFY_WORKSPACE_UPDATE, &recorded).await
                    {
                        eprintln!(
                            "windagent-guest-runtime: không gửi được workspace/update ra stdout: {error}"
                        );
                    }
                }
                Err(error) => {
                    eprintln!("windagent-guest-runtime: ghi journal workspace/update lỗi: {error}");
                    self.writer
                        .notice(
                            GuestNoticeLevel::Error,
                            format!("Không ghi được nhật ký workspace: {error}"),
                        )
                        .await;
                }
            }
        })
    }
}

/// Đưa các việc vừa làm xong ra stdout theo đúng thứ tự mà không bắt công cụ
/// phải chờ.
#[derive(Clone)]
struct ActivityOut(mpsc::UnboundedSender<GuestActivity>);

impl ActivityOut {
    fn start(writer: Arc<RpcWriter>) -> Self {
        let (tx, mut rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(activity) = rx.recv().await {
                if let Err(error) = writer.notify(NOTIFY_ACTIVITY, &activity).await {
                    eprintln!(
                        "windagent-guest-runtime: không gửi được activity/add ra stdout: {error}"
                    );
                }
            }
        });
        Self(tx)
    }

    /// Nghe audit của các lệnh agent chạy trong guest.
    fn follow(&self, audit: &AuditLog) {
        let out = self.0.clone();
        audit.add_sink(Arc::new(move |record| {
            if record.kind == AuditKind::Command {
                let _ = out.send(GuestActivity::Command {
                    ts: SafeU64::saturating(u64::try_from(record.ts).unwrap_or(0)),
                    record: record.data,
                });
            }
        }));
    }
}

impl GuiRecorder for ActivityOut {
    fn record(&self, step: GuiStep) {
        let _ = self.0.send(GuestActivity::Gui(step));
    }
}

struct ActiveSession {
    session: Arc<Session>,
    gateway: Arc<Gateway>,
    credentials: Arc<MemoryCredentials>,
    gateway_protocol: GuestGatewayProtocol,
    journal: Arc<EventJournal>,
    turn_task: Option<JoinHandle<()>>,
}

/// Trạng thái runtime của một tiến trình `windagent-guest-runtime serve`.
pub struct GuestRuntime {
    cli_session_id: SessionId,
    root: PathBuf,
    writer: Arc<RpcWriter>,
    host_calls: Arc<HostCalls>,
    state: Mutex<Option<ActiveSession>>,
}

impl GuestRuntime {
    #[must_use]
    pub fn new(cli_session_id: SessionId, root: PathBuf, writer: Arc<RpcWriter>) -> Arc<Self> {
        Arc::new(Self {
            cli_session_id,
            root,
            host_calls: HostCalls::new(Arc::clone(&writer)),
            writer,
            state: Mutex::new(None),
        })
    }

    pub async fn initialize(
        &self,
        params: GuestInitializeParams,
    ) -> Result<GuestInitializeResult, RpcError> {
        if params.protocol_version != GUEST_RUNTIME_PROTOCOL_VERSION {
            return Err(RpcError::invalid_params(format!(
                "Phiên bản giao thức {} không được hỗ trợ (hỗ trợ {}).",
                params.protocol_version, GUEST_RUNTIME_PROTOCOL_VERSION
            )));
        }
        if params.session_id != self.cli_session_id {
            return Err(RpcError::invalid_params(format!(
                "session_id `{}` không khớp tham số --session `{}`.",
                params.session_id, self.cli_session_id
            )));
        }
        if params.model_ref.is_auto() {
            return Err(RpcError::invalid_params(
                "Không được truyền model_ref `auto` vào guest-runtime; host phải giải quyết định tuyến trước.",
            ));
        }

        let mut guard = self.state.lock().await;
        if guard.is_some() {
            return Err(RpcError::new(
                ERR_ALREADY_INITIALIZED,
                "Phiên đã được khởi tạo trước đó.",
            ));
        }

        // Cài CryptoProvider mặc định cho rustls trước khi tạo client HTTP.
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

        let work_dir = self.root.join("work");
        let home_dir = self.root.join("home");
        let profile_dir = home_dir.join(".windagent");
        let journal_dir = self.root.join("journal");
        for dir in [&work_dir, &home_dir, &profile_dir, &journal_dir] {
            std::fs::create_dir_all(dir).map_err(|error| {
                RpcError::internal(format!("Không tạo được thư mục {}: {error}", dir.display()))
            })?;
        }

        write_context_files(&work_dir, &home_dir, &profile_dir, &params.context_files)?;

        let profile = ProfileRoot::new(profile_dir);
        let activity = ActivityOut::start(Arc::clone(&self.writer));
        let audit = Arc::new(AuditLog::open(profile.clone()).map_err(|error| {
            RpcError::internal(format!("Không mở được nhật ký lệnh trong guest: {error}"))
        })?);
        activity.follow(&audit);
        let registry = WorkspaceRegistry::with_audit(profile, audit);
        let workspace = registry.open(&work_dir).map_err(|error| {
            RpcError::internal(format!(
                "Không mở được workspace tại {}: {error}",
                work_dir.display()
            ))
        })?;
        let workspace_id = workspace.id().clone();

        let journal = Arc::new(EventJournal::open(&journal_dir).map_err(|error| {
            RpcError::internal(format!("Không mở được journal phiên: {error}"))
        })?);

        let update_sink: Arc<dyn UpdateSink> = Arc::new(GuestUpdateSink {
            journal: Arc::clone(&journal),
            writer: Arc::clone(&self.writer),
        });
        let workspace_sink: Arc<dyn WorkspaceSink> = Arc::new(GuestWorkspaceSink {
            workspace_id,
            journal: Arc::clone(&journal),
            writer: Arc::clone(&self.writer),
        });

        let guest_model_ref = guest_model_ref_for(&params.model_ref);
        let (gateway, credentials) = build_guest_gateway(
            &params.gateway,
            &guest_model_ref.model_id,
            params.settings.context_window.map(SafeU64::get),
        )?;

        let log_path = journal.session_log_path(&params.session_id);
        let session = if params.resume {
            let loaded = Session::load(SessionLoadParams {
                services: crate::session_services(),
                log_path,
                workspace,
                sink: update_sink,
                workspace_sink,
            })
            .await
            .map_err(map_session_error)?;
            if loaded.model_ref().ok().as_ref() != Some(&guest_model_ref) {
                loaded
                    .set_model(guest_model_ref.clone())
                    .await
                    .map_err(map_session_error)?;
            }
            if let Some(mode) = params.mode
                && loaded.mode().ok() != Some(mode)
            {
                loaded
                    .set_mode(mode, ModeSource::User)
                    .await
                    .map_err(map_session_error)?;
            }
            loaded
        } else {
            let created = Session::create_with_id(
                params.session_id.clone(),
                SessionParams {
                    services: crate::session_services(),
                    workspace,
                    model_ref: guest_model_ref,
                    title: params.title.clone(),
                    kind: SessionKind::Main,
                    parent_session_id: None,
                    sink: update_sink,
                    workspace_sink,
                    log_path: Some(log_path),
                    log_dir: None,
                    record_workspace_id: None,
                    context_window: params.settings.context_window.map(SafeU64::get),
                    max_steps: params.settings.max_steps.map(|v| v.get() as usize),
                    summary_model: None,
                    mode: params.mode,
                    context: params.settings.context.clone(),
                },
            )
            .await
            .map_err(map_session_error)?;
            // Máy ảo có thể tắt bất cứ lúc nào: phiên phải mở lại được từ đây.
            created.flush().await.map_err(map_session_error)?;
            created
        };

        session.set_gui_recorder(Arc::new(activity));
        configure_guest_session(
            &session,
            Arc::clone(&gateway),
            params.gateway.protocol.to_gateway_protocol(),
            &params.settings,
        )?;

        let seq_head = SafeU64::saturating(journal.seq_head());
        *guard = Some(ActiveSession {
            session,
            gateway,
            credentials,
            gateway_protocol: params.gateway.protocol,
            journal,
            turn_task: None,
        });

        Ok(GuestInitializeResult {
            guest_version: format!("{PKG_NAME} {PKG_VERSION}"),
            seq_head,
        })
    }

    pub async fn worker_bind(
        &self,
        params: GuestWorkerBindParams,
    ) -> Result<GuestWorkerBindResult, RpcError> {
        let guard = self.state.lock().await;
        let active = guard
            .as_ref()
            .ok_or_else(|| RpcError::new(ERR_NOT_INITIALIZED, "Phiên chưa được khởi tạo."))?;
        crate::worker::bind(&active.session, &self.host_calls, &params)?;
        Ok(GuestWorkerBindResult {})
    }

    pub fn host_reply(&self, params: GuestHostReplyParams) -> GuestHostReplyResult {
        self.host_calls.reply(params);
        GuestHostReplyResult {}
    }

    pub async fn turn_start(
        &self,
        params: GuestTurnStartParams,
    ) -> Result<GuestTurnStartResult, RpcError> {
        let mut guard = self.state.lock().await;
        let active = guard
            .as_mut()
            .ok_or_else(|| RpcError::new(ERR_NOT_INITIALIZED, "Phiên chưa được khởi tạo."))?;

        let mut content = Vec::with_capacity(1 + params.attachments.len());
        if !params.prompt.is_empty() || params.attachments.is_empty() {
            content.push(ContentBlock::Text {
                text: params.prompt,
            });
        }
        content.extend(params.attachments);

        active.session.reset_worker_turn_flags();
        let turn_id = active
            .session
            .prompt(content, None)
            .await
            .map_err(map_session_error)?;

        let session = Arc::clone(&active.session);
        let gateway = Arc::clone(&active.gateway);
        let writer = Arc::clone(&self.writer);
        let turn_for_task = turn_id.clone();
        let handle = tokio::spawn(async move {
            if let Err(error) = session.run_turn(&turn_for_task, gateway).await {
                eprintln!("windagent-guest-runtime: lỗi khi chạy lượt {turn_for_task}: {error}");
                writer
                    .notice(
                        GuestNoticeLevel::Error,
                        format!("Lỗi khi thực thi lượt {turn_for_task}: {error}"),
                    )
                    .await;
            }
        });
        active.turn_task = Some(handle);

        Ok(GuestTurnStartResult { turn_id })
    }

    pub async fn turn_cancel(
        &self,
        params: GuestTurnCancelParams,
    ) -> Result<GuestTurnCancelResult, RpcError> {
        let session = {
            let guard = self.state.lock().await;
            let active = guard
                .as_ref()
                .ok_or_else(|| RpcError::new(ERR_NOT_INITIALIZED, "Phiên chưa được khởi tạo."))?;
            Arc::clone(&active.session)
        };
        let state = session
            .cancel(Some(&params.turn_id))
            .await
            .map_err(map_session_error)?;
        Ok(GuestTurnCancelResult {
            turn_id: params.turn_id,
            state,
        })
    }

    pub async fn turn_pause(
        &self,
        params: GuestTurnPauseParams,
    ) -> Result<GuestTurnPauseResult, RpcError> {
        let guard = self.state.lock().await;
        let active = guard
            .as_ref()
            .ok_or_else(|| RpcError::new(ERR_NOT_INITIALIZED, "Phiên chưa được khởi tạo."))?;
        active
            .session
            .pause_turn(&params.turn_id, params.on)
            .map_err(map_session_error)?;
        Ok(GuestTurnPauseResult {})
    }

    pub async fn turn_steer(
        &self,
        params: GuestTurnSteerParams,
    ) -> Result<GuestTurnSteerResult, RpcError> {
        let guard = self.state.lock().await;
        let active = guard
            .as_ref()
            .ok_or_else(|| RpcError::new(ERR_NOT_INITIALIZED, "Phiên chưa được khởi tạo."))?;
        let accepted = active
            .session
            .steer(
                &params.turn_id,
                vec![ContentBlock::Text { text: params.text }],
            )
            .map_err(map_session_error)?;
        Ok(GuestTurnSteerResult { accepted })
    }

    pub async fn session_set_model(
        &self,
        params: GuestSessionSetModelParams,
    ) -> Result<GuestSessionSetModelResult, RpcError> {
        if params.model_ref.is_auto() {
            return Err(RpcError::invalid_params(
                "Không được đặt model `auto` trong guest-runtime.",
            ));
        }
        let (session, gateway, protocol) = {
            let guard = self.state.lock().await;
            let active = guard
                .as_ref()
                .ok_or_else(|| RpcError::new(ERR_NOT_INITIALIZED, "Phiên chưa được khởi tạo."))?;
            (
                Arc::clone(&active.session),
                Arc::clone(&active.gateway),
                active.gateway_protocol.to_gateway_protocol(),
            )
        };
        let guest_ref = guest_model_ref_for(&params.model_ref);
        gateway
            .upsert_model(CatalogModel {
                kind: None,
                provider_id: guest_ref.provider_id.clone(),
                model_id: guest_ref.model_id.clone(),
                display_name: guest_ref.model_id.as_str().to_string(),
                context_window: None,
                max_output_tokens: None,
                supports_tools: true,
                supports_reasoning: true,
                protocol: Some(protocol),
                price: None,
            })
            .map_err(|error| {
                RpcError::internal(format!("Không cập nhật được model cho gateway: {error}"))
            })?;
        session
            .set_model(guest_ref.clone())
            .await
            .map_err(map_session_error)?;
        Ok(GuestSessionSetModelResult {
            model_ref: guest_ref,
        })
    }

    pub async fn session_set_mode(
        &self,
        params: GuestSessionSetModeParams,
    ) -> Result<GuestSessionSetModeResult, RpcError> {
        let session = {
            let guard = self.state.lock().await;
            let active = guard
                .as_ref()
                .ok_or_else(|| RpcError::new(ERR_NOT_INITIALIZED, "Phiên chưa được khởi tạo."))?;
            Arc::clone(&active.session)
        };
        session
            .set_mode(params.mode, ModeSource::User)
            .await
            .map_err(map_session_error)?;
        Ok(GuestSessionSetModeResult { mode: params.mode })
    }

    /// Bật/tắt công cụ GUI trong guest-runtime và đặt màn hình X, socket
    /// cua-driver của phiên (`session/set_gui`). Chỉ host gọi khi dịch vụ GUI
    /// của phiên đã sẵn sàng.
    pub async fn session_set_gui(
        &self,
        params: GuestSessionSetGuiParams,
    ) -> Result<GuestSessionSetGuiResult, RpcError> {
        let session = {
            let guard = self.state.lock().await;
            let active = guard
                .as_ref()
                .ok_or_else(|| RpcError::new(ERR_NOT_INITIALIZED, "Phiên chưa được khởi tạo."))?;
            Arc::clone(&active.session)
        };
        if params.enabled {
            let display = params
                .display
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| {
                    RpcError::invalid_params("session/set_gui cần `display` khi bật GUI.")
                })?;
            let socket = params
                .socket
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| {
                    RpcError::invalid_params("session/set_gui cần `socket` khi bật GUI.")
                })?;
            session.set_gui_driver(Some(display.to_string()), Some(socket.to_string()));
        } else {
            session.set_gui_driver(None, None);
        }
        session
            .set_gui_enabled(params.enabled)
            .map_err(map_session_error)?;
        Ok(GuestSessionSetGuiResult {
            enabled: params.enabled,
            display: params.display,
            socket: params.socket,
        })
    }

    /// Cập nhật quyền điều khiển màn hình (`gui/lease`): người dùng giữ quyền
    /// thì chặn `gui_act` bằng [`HUMAN_CONTROLS_REASON`].
    pub async fn gui_lease(
        &self,
        params: GuestGuiLeaseParams,
    ) -> Result<GuestGuiLeaseResult, RpcError> {
        let session = {
            let guard = self.state.lock().await;
            let active = guard
                .as_ref()
                .ok_or_else(|| RpcError::new(ERR_NOT_INITIALIZED, "Phiên chưa được khởi tạo."))?;
            Arc::clone(&active.session)
        };
        let reason = match params.holder {
            GuestGuiLeaseHolder::Human => Some(HUMAN_CONTROLS_REASON.to_string()),
            GuestGuiLeaseHolder::Agent => None,
        };
        session.set_gui_input_blocked(reason);
        Ok(GuestGuiLeaseResult {
            holder: params.holder,
        })
    }

    pub async fn gateway_rotate(
        &self,
        params: GuestGatewayRotateParams,
    ) -> Result<GuestGatewayRotateResult, RpcError> {
        let mut guard = self.state.lock().await;
        let active = guard
            .as_mut()
            .ok_or_else(|| RpcError::new(ERR_NOT_INITIALIZED, "Phiên chưa được khởi tạo."))?;

        let protocol = params.protocol.unwrap_or(active.gateway_protocol);
        let config = GuestGatewayConfig {
            base_url: params.base_url,
            token: params.token,
            protocol,
        };
        let provider = build_guest_provider(&config)?;
        register_secret(&config.token);
        active.credentials.insert(&provider.id, &config.token);
        active
            .gateway
            .upsert_provider(provider)
            .map_err(|error| RpcError::internal(format!("Không xoay được gateway: {error}")))?;
        active
            .session
            .set_protocol(protocol.to_gateway_protocol())
            .map_err(map_session_error)?;
        active.gateway_protocol = protocol;

        Ok(GuestGatewayRotateResult { rotated: true })
    }

    pub async fn events_since(
        &self,
        params: GuestEventsSinceParams,
    ) -> Result<GuestEventsSinceResult, RpcError> {
        let journal =
            {
                let guard = self.state.lock().await;
                match guard.as_ref() {
                    Some(active) => Arc::clone(&active.journal),
                    None => {
                        // Cho phép đọc journal nếu tiến trình vừa bật lại chưa gọi initialize.
                        Arc::new(EventJournal::open(self.root.join("journal")).map_err(
                            |error| RpcError::internal(format!("Không mở được journal: {error}")),
                        )?)
                    }
                }
            };
        let (seq_head, events) = journal
            .events_since(params.seq.get())
            .map_err(|error| RpcError::internal(format!("Đọc journal lỗi: {error}")))?;
        Ok(GuestEventsSinceResult {
            seq_head: SafeU64::saturating(seq_head),
            events,
        })
    }

    /// Quét `<root>/work` so với `params.base_files`, phát các thông báo
    /// `changes/chunk` (base64 theo khối) ra stdout rồi trả bảng metadata
    /// `GuestChangesExportResult`.
    pub async fn changes_export(
        &self,
        params: GuestChangesExportParams,
    ) -> Result<GuestChangesExportResult, RpcError> {
        let work_dir = self.root.join("work");
        if !work_dir.exists() {
            return Err(RpcError::new(
                ERR_NOT_FOUND,
                format!("Thư mục làm việc chưa tồn tại: {}", work_dir.display()),
            ));
        }

        let (tx, mut rx) = tokio::sync::mpsc::channel(32);
        let export_task = tokio::task::spawn_blocking(move || {
            crate::export::export_changes_streaming(&work_dir, &params, |chunk| {
                tx.blocking_send(chunk).map_err(|_| {
                    std::io::Error::new(
                        std::io::ErrorKind::BrokenPipe,
                        "kênh gửi changes/chunk đã đóng",
                    )
                })
            })
        });

        let mut write_error: Option<std::io::Error> = None;
        while let Some(chunk) = rx.recv().await {
            if write_error.is_none()
                && let Err(error) = self.writer.notify(NOTIFY_CHANGES_CHUNK, &chunk).await
            {
                write_error = Some(error);
            }
        }

        let result = export_task
            .await
            .map_err(|error| RpcError::internal(format!("Tác vụ changes/export bị hủy: {error}")))?
            .map_err(|error| RpcError::internal(format!("Lỗi xuất thay đổi: {error}")))?;

        if let Some(error) = write_error {
            return Err(RpcError::internal(format!(
                "Không ghi được thông báo changes/chunk ra stdout: {error}"
            )));
        }

        Ok(result)
    }

    /// Đọc một phần nội dung đã cất trong profile của guest.
    pub async fn content_read(
        &self,
        params: GuestContentReadParams,
    ) -> Result<GuestContentReadResult, RpcError> {
        let missing = || RpcError::new(ERR_NOT_FOUND, "Không tìm thấy nội dung này.");
        let hash = Sha256Hex::parse(params.content_ref.as_str()).map_err(|_| missing())?;
        let objects = ObjectStore::new(&ProfileRoot::new(self.root.join("home/.windagent")));
        let offset = params.offset.get();
        let (part, total) = tokio::task::spawn_blocking(move || {
            let mut file = objects.open(&hash)?;
            let total = file.metadata()?.len();
            let mut part = Vec::new();
            file.seek(SeekFrom::Start(offset))?;
            file.take(GUEST_CONTENT_CHUNK_BYTES as u64)
                .read_to_end(&mut part)?;
            Ok::<_, std::io::Error>((part, total))
        })
        .await
        .map_err(|error| RpcError::internal(format!("Tác vụ content/read bị hủy: {error}")))?
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => missing(),
            _ => RpcError::internal(format!("Đọc nội dung lỗi: {error}")),
        })?;
        Ok(GuestContentReadResult {
            data_base64: windagent_text::encode_base64(&part),
            total_bytes: SafeU64::saturating(total),
        })
    }

    pub async fn ping(&self) -> Result<GuestPingResult, RpcError> {
        let seq_head = {
            let guard = self.state.lock().await;
            guard
                .as_ref()
                .map(|active| active.journal.seq_head())
                .unwrap_or(0)
        };
        Ok(GuestPingResult {
            pong: true,
            seq_head: SafeU64::saturating(seq_head),
        })
    }

    pub async fn shutdown_graceful(&self, graceful: bool) -> Result<GuestShutdownResult, RpcError> {
        let taken = {
            let mut guard = self.state.lock().await;
            guard.take()
        };
        if let Some(mut active) = taken {
            if graceful {
                let _ = active.session.interrupt_for_shutdown(None).await;
                if let Some(handle) = active.turn_task.take() {
                    let _ = tokio::time::timeout(GRACEFUL_SHUTDOWN_TIMEOUT, handle).await;
                }
            } else {
                let _ = active.session.cancel(None).await;
                if let Some(handle) = active.turn_task.take() {
                    handle.abort();
                }
            }
            let _ = active.session.flush().await;
            let _ = active.session.close_without_hook().await;
        }
        Ok(GuestShutdownResult { ok: true })
    }
}

fn guest_model_ref_for(requested: &ModelRef) -> ModelRef {
    let model_id = if requested.model_id.as_str().trim().is_empty() {
        ModelId::from("session")
    } else {
        requested.model_id.clone()
    };
    ModelRef {
        provider_id: ProviderId::from(GUEST_PROVIDER_ID),
        model_id,
    }
}

fn normalize_gateway_base_url(raw: &str) -> Result<String, RpcError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(RpcError::invalid_params(
            "gateway.base_url không được để trống.",
        ));
    }
    let parsed = url::Url::parse(trimmed).map_err(|error| {
        RpcError::invalid_params(format!("gateway.base_url không hợp lệ: {error}"))
    })?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(RpcError::invalid_params(
            "gateway.base_url chỉ chấp nhận giao thức http hoặc https.",
        ));
    }
    let clean = trimmed.trim_end_matches('/');
    if parsed.path().is_empty() || parsed.path() == "/" {
        Ok(format!("{clean}/v1"))
    } else {
        Ok(clean.to_string())
    }
}

fn build_guest_provider(config: &GuestGatewayConfig) -> Result<Provider, RpcError> {
    let base_url = normalize_gateway_base_url(&config.base_url)?;
    let protocol = config.protocol.to_gateway_protocol();
    let auth = match config.protocol {
        GuestGatewayProtocol::OpenaiChat | GuestGatewayProtocol::OpenaiResponses => {
            AuthKind::Bearer
        }
        GuestGatewayProtocol::Anthropic => AuthKind::XApiKey,
    };
    Ok(Provider {
        id: ProviderId::from(GUEST_PROVIDER_ID),
        name: "WindAgent Host Gateway".to_string(),
        protocol,
        protocols: vec![protocol],
        base_url,
        auth,
        include_usage: true,
        // The host gateway accepts it and decides again for the real upstream.
        reasoning_replay: Some(ReasoningReplay::ReasoningContent),
    })
}

fn build_guest_gateway(
    config: &GuestGatewayConfig,
    model_id: &ModelId,
    context_window: Option<u64>,
) -> Result<(Arc<Gateway>, Arc<MemoryCredentials>), RpcError> {
    let provider = build_guest_provider(config)?;
    register_secret(&config.token);
    let credentials = Arc::new(MemoryCredentials::new());
    credentials.insert(&provider.id, &config.token);
    let model = CatalogModel {
        kind: None,
        provider_id: provider.id.clone(),
        model_id: model_id.clone(),
        display_name: model_id.as_str().to_string(),
        context_window,
        max_output_tokens: None,
        supports_tools: true,
        supports_reasoning: true,
        protocol: Some(provider.protocol),
        price: None,
    };
    let gateway = Gateway::single_provider(
        provider,
        model,
        credentials.clone() as Arc<dyn CredentialSource>,
        Arc::new(NoopUsageSink),
        true,
    );
    Ok((Arc::new(gateway), credentials))
}

fn configure_guest_session(
    session: &Session,
    gateway: Arc<Gateway>,
    protocol: Protocol,
    settings: &GuestAgentSettings,
) -> Result<(), RpcError> {
    session.set_guest_mode(true);
    session.set_models(gateway);
    session.set_protocol(protocol).map_err(map_session_error)?;
    session
        .set_tools(ToolRegistry::guest())
        .map_err(map_session_error)?;

    if let Some(max_steps) = settings.max_steps {
        session.set_max_steps(max_steps.get().max(1) as usize);
    }
    if let Some(timeout_s) = settings.command_timeout_s {
        session.set_command_timeout_s(timeout_s.get().clamp(1, 1800));
    }
    if let Some(window) = settings.context_window {
        session.set_context_window(window.get());
    }
    if settings.context.is_some() {
        session
            .set_context_settings(settings.context.clone())
            .map_err(map_session_error)?;
    }
    if !settings.deny_path_globs.is_empty() || !settings.deny_command_prefixes.is_empty() {
        session
            .set_rules(Rules {
                deny_path_globs: settings.deny_path_globs.clone(),
                deny_command_prefixes: settings.deny_command_prefixes.clone(),
                ..Rules::default()
            })
            .map_err(map_session_error)?;
    }
    if settings.web_search.is_some() {
        session.set_web_search_settings(settings.web_search.clone());
    }
    if settings.skills.is_some() {
        session.set_skills_settings(settings.skills.clone());
    }
    if let Some(memory_enabled) = settings.memory_enabled {
        session.set_memory_enabled(memory_enabled);
    }
    Ok(())
}

fn write_context_files(
    work_dir: &Path,
    home_dir: &Path,
    profile_dir: &Path,
    files: &[GuestContextFile],
) -> Result<(), RpcError> {
    for file in files {
        let rel = validate_relative_context_path(&file.path)?;
        let normalized = file.path.trim().replace('\\', "/");
        let target = if normalized.starts_with("skills/") || normalized.starts_with("memory/") {
            profile_dir.join(&rel)
        } else if normalized.starts_with(".windagent/") {
            home_dir.join(&rel)
        } else {
            work_dir.join(&rel)
        };
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                RpcError::internal(format!(
                    "Không tạo được thư mục cho context_file `{}`: {error}",
                    file.path
                ))
            })?;
        }
        std::fs::write(&target, &file.content).map_err(|error| {
            RpcError::internal(format!(
                "Không ghi được context_file `{}`: {error}",
                file.path
            ))
        })?;
    }
    Ok(())
}

fn validate_relative_context_path(raw: &str) -> Result<PathBuf, RpcError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(RpcError::invalid_params(
            "context_files.path không hợp lệ (rỗng hoặc chứa byte NUL).",
        ));
    }
    let normalized = trimmed.replace('\\', "/");
    let path = Path::new(&normalized);
    if path.is_absolute() {
        return Err(RpcError::invalid_params(format!(
            "context_files.path phải là đường dẫn tương đối: `{raw}`"
        )));
    }
    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(RpcError::invalid_params(format!(
                    "context_files.path không được chứa `..` hoặc gốc tuyệt đối: `{raw}`"
                )));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(RpcError::invalid_params(format!(
            "context_files.path không hợp lệ: `{raw}`"
        )));
    }
    Ok(clean)
}

fn map_session_error(error: SessionError) -> RpcError {
    match error {
        SessionError::Busy(turn_id) => {
            RpcError::new(ERR_BUSY, format!("Phiên đang bận với lượt {turn_id}."))
        }
        SessionError::NoTurn | SessionError::TurnNotFound(_) => {
            RpcError::new(ERR_NOT_FOUND, error.to_string())
        }
        other => RpcError::internal(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_gateway_base_url_appends_v1_only_for_root_urls() {
        assert_eq!(
            normalize_gateway_base_url("http://10.0.0.1:18080").expect("root"),
            "http://10.0.0.1:18080/v1"
        );
        assert_eq!(
            normalize_gateway_base_url("http://10.0.0.1:18080/").expect("slash"),
            "http://10.0.0.1:18080/v1"
        );
        assert_eq!(
            normalize_gateway_base_url("http://127.0.0.1:9000/v1").expect("v1"),
            "http://127.0.0.1:9000/v1"
        );
        assert!(normalize_gateway_base_url("ftp://10.0.0.1:18080").is_err());
    }

    #[test]
    fn context_path_rejects_traversal_and_absolute() {
        assert!(validate_relative_context_path("../secret").is_err());
        assert!(validate_relative_context_path("/etc/passwd").is_err());
        assert!(validate_relative_context_path("AGENTS.md").is_ok());
        assert!(validate_relative_context_path("skills/demo/SKILL.md").is_ok());
    }
}
