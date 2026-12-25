//! Which function answers which call.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use futures_util::stream::BoxStream;
use windagent_service::Bytes;
use windagent_types::{Failure, SessionId};
use windagent_vm_api::{
    AgentVmSetResourcesParams, AgentVmSettings, AgentVmStatusResult, AgentVmTemplateResult,
    AttachedMachine, CleanupCandidate, CleanupReport, CommandEvent, CommandRun, GuestEvent,
    GuestExec, GuestFolder, GuestProgram, ImportReport, MachineSample, MachineSpec, OwnMachines,
    Screens, SessionFolder, SharedMachineSize, SharedMachines, SharedScreen, TerminalSize,
    Terminals, VmConsoleResult, VmDiffResult, VmDisplayLeaseHolder, VmDisplayOpenParams,
    VmDisplayOpenResult, VmDisplayStatusResult, VmExecInfo, VmExecOutputResult, VmExecStdinParams,
    VmExecStdinResult, VmFileChange, VmGuiTemplateResult, VmLogResult, VmOrphansResult, VmProcess,
    VmResizeParams, VmResourcesResult, VmResourcesSetParams, VmSetNetworkParams, VmSettings,
    VmState, VmStatusResult, VmSyncEntry, VmTerminalReadResult,
};

use super::host::{HostSession, HostWaiter, folder};
use super::{Front, own, programs, screens, sessions, shared, upkeep};

type Reply<'a, T, E = Failure> = BoxFuture<'a, Result<T, E>>;

fn size(bytes: u64) -> usize {
    usize::try_from(bytes).unwrap_or(usize::MAX)
}

impl Front {
    fn host_session(&self, session: SessionFolder) -> HostSession {
        HostSession {
            host: Arc::clone(&self.host),
            session,
        }
    }
}

impl OwnMachines for Front {
    fn attach(
        &self,
        session: SessionFolder,
        defaults: Option<VmSettings>,
        wanted: Option<VmSettings>,
    ) -> Reply<'_, AttachedMachine> {
        Box::pin(async move {
            let session = self.host_session(session);
            let attached =
                self.service
                    .attach_session(&session, defaults.as_ref(), wanted.as_ref());
            Ok(attached.await?)
        })
    }

    fn attach_again(
        &self,
        session: SessionFolder,
        defaults: Option<VmSettings>,
    ) -> Reply<'_, Option<AttachedMachine>> {
        Box::pin(async move {
            let session = self.host_session(session);
            let attached = self
                .service
                .attach_loaded_session(&session, defaults.as_ref());
            Ok(attached.await)
        })
    }

    fn start(&self, session: SessionId) -> Reply<'_, ()> {
        Box::pin(async move { Ok(self.service.start_session_machine(session.as_str()).await?) })
    }

    fn stop(
        &self,
        session: SessionId,
        force: bool,
        timeout: Option<Duration>,
    ) -> Reply<'_, VmState> {
        Box::pin(async move { own::stop(&self.service, &session, force, timeout).await })
    }

    fn delete(&self, session: SessionId, delete_data: bool) -> Reply<'_, VmState> {
        Box::pin(async move { own::delete(&self.service, &session, delete_data).await })
    }

    fn forget(&self, session: SessionId) -> Reply<'_, ()> {
        Box::pin(async move {
            self.service.delete_session_vm(session.as_str()).await;
            Ok(())
        })
    }

    fn status(&self, session: SessionId) -> Reply<'_, VmStatusResult> {
        Box::pin(async move { own::status(&self.service, &session).await })
    }

    fn resize(&self, params: VmResizeParams) -> Reply<'_, VmState> {
        Box::pin(async move { own::resize(&self.service, params).await })
    }

    fn resources(&self, session: SessionId) -> Reply<'_, VmResourcesResult> {
        Box::pin(async move { own::resources(&self.service, &session).await })
    }

    fn set_resources(&self, params: VmResourcesSetParams) -> Reply<'_, VmResourcesResult> {
        Box::pin(async move { own::set_resources(&self.service, params).await })
    }

    fn set_network(&self, params: VmSetNetworkParams) -> Reply<'_, VmState> {
        Box::pin(async move { own::set_network(&self.service, params).await })
    }

    fn turn_started(&self, session: SessionId) -> Reply<'_, ()> {
        Box::pin(async move {
            self.service.sync_turn_start(session.as_str()).await;
            Ok(())
        })
    }

    fn turn_ended(&self, session: SessionId) -> Reply<'_, ()> {
        Box::pin(async move {
            self.service.sync_turn_end(session.as_str()).await;
            Ok(())
        })
    }

    fn export(&self, session: SessionId) -> Reply<'_, u64> {
        Box::pin(async move {
            let changed = self.service.export_to_work(session.as_str()).await;
            changed.map_err(own::vm_error)
        })
    }

    fn import(&self, session: SessionFolder) -> Reply<'_, ImportReport, String> {
        Box::pin(async move {
            let id = session.session_id.clone();
            let folder = folder(&self.host, session);
            self.service.import_from_work(id.as_str(), &folder).await
        })
    }

    fn changes(&self, session: SessionFolder) -> Reply<'_, Vec<VmFileChange>, String> {
        Box::pin(async move {
            let id = session.session_id.clone();
            let folder = folder(&self.host, session);
            self.service.changes_preview(id.as_str(), &folder).await
        })
    }

    fn resolve_conflict(
        &self,
        session: SessionFolder,
        path: String,
        keep_guest: bool,
    ) -> Reply<'_, bool> {
        Box::pin(async move {
            let id = session.session_id.clone();
            let folder = folder(&self.host, session);
            self.service
                .resolve_conflict(id.as_str(), &folder, &path, keep_guest)
                .await
        })
    }

    fn diff(&self, session: SessionFolder, path: String) -> Reply<'_, VmDiffResult> {
        Box::pin(async move {
            let id = session.session_id.as_str();
            Ok(self.service.diff_files(id, &session.root, &path).await?)
        })
    }

    fn sync_log(&self, session: SessionId, limit: u64) -> Reply<'_, Vec<VmSyncEntry>> {
        Box::pin(async move { Ok(self.service.sync_log(session.as_str(), limit)) })
    }

    fn log(&self, session: SessionId, tail_lines: u64) -> Reply<'_, VmLogResult> {
        Box::pin(async move { own::log(&self.service, &session, size(tail_lines)).await })
    }

    fn console(&self, session: SessionId, max_bytes: u64) -> Reply<'_, VmConsoleResult> {
        Box::pin(async move { own::console(&self.service, &session, size(max_bytes)).await })
    }

    fn processes(&self, session: SessionId) -> Reply<'_, Option<Vec<VmProcess>>> {
        Box::pin(async move { own::processes(&self.service, &session).await })
    }

    fn execs(&self, session: SessionId) -> Reply<'_, Vec<VmExecInfo>> {
        Box::pin(async move { Ok(self.service.list_execs_all(session.as_str()).await) })
    }

    fn exec_output(
        &self,
        session: SessionId,
        exec_id: String,
        max_bytes: u64,
    ) -> Reply<'_, VmExecOutputResult> {
        Box::pin(async move {
            let output = self
                .service
                .exec_output(session.as_str(), &exec_id, size(max_bytes))
                .await;
            output.map_err(own::operation_error)
        })
    }

    fn exec_stdin(&self, params: VmExecStdinParams) -> Reply<'_, VmExecStdinResult> {
        Box::pin(async move {
            let session = params.session_id.as_str();
            let (accepted, stdin_open) = self
                .service
                .exec_stdin(session, &params.exec_id, params.data, params.close)
                .await?;
            Ok(VmExecStdinResult {
                accepted_bytes: windagent_types::SafeU64::saturating(accepted),
                stdin_open,
            })
        })
    }

    fn exec_cancel(&self, session: SessionId, exec_id: String) -> Reply<'_, bool> {
        Box::pin(async move { Ok(self.service.cancel_exec(session.as_str(), &exec_id).await?) })
    }

    fn exec_forget(&self, session: SessionId, exec_id: String) -> Reply<'_, bool> {
        Box::pin(async move {
            let forgotten = self.service.exec_forget(session.as_str(), &exec_id).await;
            forgotten.map_err(own::operation_error)
        })
    }

    fn boot(&self, machine: SessionId, spec: MachineSpec) -> Reply<'_, ()> {
        Box::pin(async move { own::boot(&self.service, &machine, spec).await })
    }

    fn sample(&self, machine: SessionId) -> Reply<'_, Option<MachineSample>> {
        Box::pin(async move { Ok(own::sample(&self.service, &machine).await) })
    }

    fn clear_intentional_stop(&self, machine: SessionId) -> Reply<'_, ()> {
        self.service.clear_intentional_stop(machine.as_str());
        Box::pin(async { Ok(()) })
    }

    fn take_intentional_stop(&self, machine: SessionId) -> Reply<'_, bool> {
        let asked = self.service.take_intentional_stop(machine.as_str());
        Box::pin(async move { Ok(asked) })
    }

    fn orphans(
        &self,
        live: Vec<SessionId>,
        shared: String,
        clean: bool,
    ) -> Reply<'_, VmOrphansResult> {
        Box::pin(async move {
            let live = live.into_iter().map(|id| id.0).collect();
            upkeep::orphans(&self.service, live, shared, clean).await
        })
    }

    fn gui_template(&self, build: bool) -> Reply<'_, VmGuiTemplateResult> {
        Box::pin(async move {
            let info = self.service.gui_template(build).await;
            Ok(upkeep::gui_template_result(info))
        })
    }

    fn run(&self, run: CommandRun) -> BoxStream<'static, Result<CommandEvent, String>> {
        self.runs.start(Arc::clone(&self.service), run)
    }

    fn cancel_run(&self, run_id: String) {
        self.runs.cancel(&run_id);
    }
}

impl SharedMachines for Front {
    fn configure(&self, settings: Option<AgentVmSettings>) -> Reply<'_, (), String> {
        self.service.agent_vm().configure(settings.as_ref());
        Box::pin(async { Ok(()) })
    }

    fn set_autoscale(&self, cpu: Option<bool>, memory: Option<bool>) -> Reply<'_, (), String> {
        self.service.agent_vm().set_autoscale_flags(cpu, memory);
        Box::pin(async { Ok(()) })
    }

    fn status(&self, vm: String) -> Reply<'_, AgentVmStatusResult> {
        Box::pin(async move { shared::status(&self.service, &vm).await })
    }

    fn ensure_running(&self, vm: String) -> Reply<'_, (), String> {
        Box::pin(async move {
            self.service
                .agent_vm()
                .ensure_running(&vm)
                .await
                .map_err(|error| error.to_string())?;
            self.service.start_agent_vm_autoscale(&vm).await;
            Ok(())
        })
    }

    fn start(&self, vm: String, size: SharedMachineSize) -> Reply<'_, AgentVmStatusResult> {
        Box::pin(async move { shared::start(&self.service, &vm, size).await })
    }

    fn stop(&self, vm: String, force: bool) -> Reply<'_, AgentVmStatusResult> {
        Box::pin(async move { shared::stop(&self.service, &vm, force).await })
    }

    fn resize(&self, params: AgentVmSetResourcesParams) -> Reply<'_, AgentVmStatusResult> {
        Box::pin(async move { shared::set_resources(&self.service, params).await })
    }

    fn resize_disk(&self, vm: String, disk_gib: u64) -> Reply<'_, AgentVmStatusResult> {
        Box::pin(async move { shared::resize_disk(&self.service, &vm, disk_gib).await })
    }

    fn build_template(&self) -> Reply<'_, AgentVmTemplateResult> {
        Box::pin(async move { Ok(shared::build_template(&self.service).await) })
    }

    fn template_status(&self) -> Reply<'_, AgentVmTemplateResult> {
        let info = shared::template_status(&self.service);
        Box::pin(async move { Ok(info) })
    }

    fn gui_template(&self, vm: String, build: bool) -> Reply<'_, VmGuiTemplateResult> {
        Box::pin(async move {
            let info = self.service.agent_vm().shared_gui_template(&vm, build);
            Ok(upkeep::gui_template_result(info.await))
        })
    }

    fn cleanup(&self, vm: String, older_than_s: Option<u64>) -> Reply<'_, u64> {
        Box::pin(async move { shared::cleanup(&self.service, &vm, older_than_s).await })
    }

    fn folders(&self, vm: String) -> Reply<'_, Option<Vec<GuestFolder>>, String> {
        Box::pin(async move { shared::folders(&self.service, &vm).await })
    }

    fn cleanup_folders(
        &self,
        vm: String,
        candidates: Vec<CleanupCandidate>,
        now_ms: i64,
    ) -> Reply<'_, CleanupReport, String> {
        Box::pin(
            async move { shared::cleanup_folders(&self.service, &vm, &candidates, now_ms).await },
        )
    }

    fn console(&self, vm: String, max_bytes: u64) -> Reply<'_, VmConsoleResult, String> {
        Box::pin(async move {
            let console = self.service.agent_vm().console_tail(&vm, size(max_bytes));
            let (text, truncated) = console.await?;
            Ok(VmConsoleResult { text, truncated })
        })
    }

    fn sample(&self, vm: String) -> Reply<'_, Option<MachineSample>, String> {
        Box::pin(async move { shared::sample(&self.service, &vm).await })
    }

    fn clear_intentional_stop(&self, vm: String) -> Reply<'_, (), String> {
        self.service.agent_vm().clear_intentional_stop(&vm);
        Box::pin(async { Ok(()) })
    }

    fn take_intentional_stop(&self, vm: String) -> Reply<'_, bool, String> {
        let asked = self.service.agent_vm().take_intentional_stop(&vm);
        Box::pin(async move { Ok(asked) })
    }

    fn open_gateway(&self, vm: String, port: u16) -> Reply<'_, u16, String> {
        Box::pin(async move { self.service.agent_vm().set_gateway_target(&vm, port).await })
    }

    fn install(&self, vm: String, name: String, file: PathBuf) -> Reply<'_, String, String> {
        Box::pin(async move { programs::install(&self.service, &vm, &name, &file).await })
    }

    fn attach_session(&self, vm: String, session: SessionId) -> Reply<'_, (), String> {
        Box::pin(async move {
            let agent_vm = self.service.agent_vm();
            agent_vm.attach_session(&vm, session.as_str()).await
        })
    }

    fn detach_session(
        &self,
        vm: String,
        session: SessionId,
        remove_data: bool,
    ) -> Reply<'_, (), String> {
        Box::pin(async move {
            let agent_vm = self.service.agent_vm();
            agent_vm
                .detach_session(&vm, session.as_str(), remove_data)
                .await
        })
    }

    fn kill_session(&self, vm: String, session: SessionId) -> Reply<'_, VmState, String> {
        Box::pin(async move { sessions::kill(&self.service, &vm, &session).await })
    }

    fn session_status(
        &self,
        vm: String,
        session: SessionId,
        gui: bool,
    ) -> Reply<'_, VmStatusResult> {
        Box::pin(async move { sessions::status(&self.service, &vm, &session, gui).await })
    }

    fn session_resources(&self, vm: String, session: SessionId) -> Reply<'_, VmResourcesResult> {
        Box::pin(async move { sessions::resources(&self.service, &vm, &session).await })
    }

    fn set_session_resources(&self, vm: String, params: VmResourcesSetParams) -> Reply<'_, ()> {
        Box::pin(async move { sessions::set_resources(&self.service, &vm, &params).await })
    }

    fn session_diff(
        &self,
        vm: String,
        session: SessionFolder,
        path: String,
    ) -> Reply<'_, VmDiffResult> {
        Box::pin(async move {
            let id = session.session_id.as_str();
            let diff = self
                .service
                .shared_diff_files(&vm, id, &session.root, &path);
            Ok(diff.await?)
        })
    }

    fn session_log(
        &self,
        vm: String,
        session: SessionId,
        tail_lines: u64,
    ) -> Reply<'_, VmLogResult, String> {
        Box::pin(async move {
            let agent_vm = self.service.agent_vm();
            let lines = agent_vm.journal_tail(&vm, session.as_str(), size(tail_lines));
            Ok(VmLogResult {
                lines: lines.await?,
            })
        })
    }

    fn session_processes(
        &self,
        vm: String,
        session: SessionId,
    ) -> Reply<'_, Vec<VmProcess>, String> {
        Box::pin(async move {
            let agent_vm = self.service.agent_vm();
            agent_vm
                .probe_session_processes(&vm, session.as_str())
                .await
        })
    }

    fn execs(&self, vm: String) -> Reply<'_, Vec<GuestExec>, String> {
        Box::pin(async move { programs::list(&self.service, &vm).await })
    }

    fn write_stdin(
        &self,
        vm: String,
        exec_id: String,
        data: Bytes,
        close: bool,
    ) -> Reply<'_, (), String> {
        Box::pin(async move {
            programs::write_stdin(&self.service, &vm, &exec_id, &data.0, close).await
        })
    }

    fn spawn(
        &self,
        vm: String,
        session: SessionId,
        program: GuestProgram,
    ) -> BoxStream<'static, Result<GuestEvent, String>> {
        let agent_vm = Arc::clone(self.service.agent_vm());
        programs::events(async move {
            agent_vm
                .spawn_in_session_with_stdin(
                    &vm,
                    session.as_str(),
                    &program.argv,
                    &[],
                    program.stdin,
                    Some(program.tag),
                )
                .await
        })
    }

    fn follow(
        &self,
        vm: String,
        exec: GuestExec,
    ) -> BoxStream<'static, Result<GuestEvent, String>> {
        let agent_vm = Arc::clone(self.service.agent_vm());
        programs::events(async move {
            agent_vm
                .attach_exec_from(&vm, &exec.exec_id, exec.stdout_len, exec.stderr_len)
                .await
        })
    }
}

impl Screens for Front {
    fn prepare(&self, session: SessionId) -> Reply<'_, VmDisplayLeaseHolder, String> {
        Box::pin(async move {
            let screens = self.service.agent_vm().display();
            screens
                .bind_session(session.as_str(), None, true)
                .await
                .map_err(|error| format!("Không cấp được màn hình cho phiên: {error}"))?;
            Ok(screens.lease(session.as_str()))
        })
    }

    fn start_gui(&self, vm: String, session: SessionId) -> Reply<'_, (), String> {
        Box::pin(async move {
            let waiter = Arc::new(HostWaiter {
                host: Arc::clone(&self.host),
                session: session.clone(),
            });
            let agent_vm = self.service.agent_vm();
            agent_vm
                .start_gui_session(&vm, session.as_str(), Some(waiter))
                .await;
            Ok(())
        })
    }

    fn check_shared(&self, vm: String) -> Reply<'_, ()> {
        Box::pin(async move { screens::check_shared(&self.service, &vm).await })
    }

    fn open(
        &self,
        params: VmDisplayOpenParams,
        shared: Option<SharedScreen>,
    ) -> Reply<'_, VmDisplayOpenResult> {
        Box::pin(async move { screens::display_open(&self.service, params, shared).await })
    }

    fn close(&self, session: SessionId, shared: Option<String>) -> Reply<'_, ()> {
        Box::pin(async move {
            screens::display_close(&self.service, &session, shared.as_deref()).await;
            Ok(())
        })
    }

    fn close_all(&self) -> Reply<'_, ()> {
        Box::pin(async move {
            screens::close_all_displays(&self.service).await;
            Ok(())
        })
    }

    fn status(
        &self,
        session: SessionId,
        shared: Option<String>,
    ) -> Reply<'_, VmDisplayStatusResult> {
        let status = screens::display_status(&self.service, session, shared.as_deref());
        Box::pin(async move { Ok(status) })
    }

    fn ticket(&self, session: SessionId, shared: Option<String>) -> Reply<'_, String> {
        Box::pin(async move {
            screens::display_ticket(&self.service, &session, shared.as_deref()).await
        })
    }

    fn set_holder(
        &self,
        session: SessionId,
        shared: Option<String>,
        holder: VmDisplayLeaseHolder,
    ) -> Reply<'_, VmDisplayLeaseHolder> {
        Box::pin(async move {
            screens::set_holder(&self.service, &session, shared.as_deref(), holder).await
        })
    }
}

impl Terminals for Front {
    fn open(
        &self,
        session: SessionId,
        shared: Option<String>,
        size: TerminalSize,
    ) -> Reply<'_, String> {
        Box::pin(async move {
            let (id, TerminalSize { cols, rows }) = (session.as_str(), size);
            let opened = match shared {
                Some(vm) => self.service.shared_terminal_open(&vm, id, cols, rows).await,
                None => self.service.terminal_open(id, cols, rows).await,
            };
            opened.map_err(own::operation_error)
        })
    }

    fn read(
        &self,
        session: SessionId,
        terminal_id: String,
        offset: u64,
    ) -> Reply<'_, VmTerminalReadResult> {
        Box::pin(async move {
            let chunk = self
                .service
                .terminal_read(session.as_str(), &terminal_id, offset)
                .await
                .map_err(own::operation_error)?;
            Ok(VmTerminalReadResult {
                data_base64: windagent_text::encode_base64(&chunk.data),
                next_offset: windagent_types::SafeU64::saturating(chunk.next_offset),
                exited: chunk.exited,
                exit_code: chunk.exit_code,
            })
        })
    }

    fn write(&self, session: SessionId, terminal_id: String, data: Bytes) -> Reply<'_, ()> {
        Box::pin(async move {
            let written = self
                .service
                .terminal_write(session.as_str(), &terminal_id, &data.0)
                .await;
            written.map_err(own::operation_error)
        })
    }

    fn resize(&self, session: SessionId, terminal_id: String, size: TerminalSize) -> Reply<'_, ()> {
        Box::pin(async move {
            let resized = self
                .service
                .terminal_resize(session.as_str(), &terminal_id, size.cols, size.rows)
                .await;
            resized.map_err(own::operation_error)
        })
    }

    fn close(&self, session: SessionId, terminal_id: String) -> Reply<'_, ()> {
        Box::pin(async move {
            let closed = self
                .service
                .terminal_close(session.as_str(), &terminal_id)
                .await;
            closed.map_err(own::operation_error)
        })
    }

    fn close_all(&self) -> Reply<'_, ()> {
        Box::pin(async move {
            self.service.close_all_terminals_all_sessions().await;
            Ok(())
        })
    }
}
