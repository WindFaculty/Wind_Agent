//! Programs of the host that run in a shared machine.

use std::future::Future;
use std::path::Path;

use futures_util::StreamExt as _;
use futures_util::stream::{self, BoxStream};
use windagent_guestd_proto::{ExecState, Stream};
use windagent_text::sha256_hex;
use windagent_vm_api::{GuestEvent, GuestExec};

use crate::guestd::install::MAX_GUESTD_INPUT_BYTES;
use crate::guestd::{ExecEvent, ExecHandle};
use crate::service::VmService;

/// Puts the program into the machine unless this very one is there. Returns its
/// path in the guest.
pub(super) async fn install(
    state: &VmService,
    vm: &str,
    name: &str,
    file: &Path,
) -> Result<String, String> {
    let bytes = tokio::fs::read(file)
        .await
        .map_err(|error| format!("Không đọc được binary {}: {error}", file.display()))?;
    let sha = sha256_hex(&bytes);
    let agent_vm = state.agent_vm();
    // The name `upgrade_binary` gives this version.
    let expected = format!("{name}.{}", sha.get(..8).unwrap_or("00000000"));
    match agent_vm.installed_binary_target(vm, name).await {
        Ok(Some(current)) if current == expected => Ok(format!("/opt/windagent/bin/{name}")),
        _ => agent_vm.upgrade_binary(vm, name, file).await,
    }
}

pub(super) async fn list(state: &VmService, vm: &str) -> Result<Vec<GuestExec>, String> {
    let execs = state.agent_vm().list_execs(vm).await?;
    let exec = |record: windagent_guestd_proto::ExecRecord| GuestExec {
        running: matches!(record.state, ExecState::Running),
        exec_id: record.exec_id,
        tag: record.tag,
        stdout_len: record.stdout_len,
        stderr_len: record.stderr_len,
    };
    Ok(execs.into_iter().map(exec).collect())
}

/// In parts the guest accepts; the last one closes the input if asked to.
pub(super) async fn write_stdin(
    state: &VmService,
    vm: &str,
    exec_id: &str,
    data: &[u8],
    close: bool,
) -> Result<(), String> {
    let agent_vm = state.agent_vm();
    let mut rest = data;
    loop {
        let (part, after) = rest.split_at(rest.len().min(MAX_GUESTD_INPUT_BYTES));
        rest = after;
        let last = rest.is_empty();
        agent_vm
            .write_stdin(vm, exec_id, part, close && last)
            .await?;
        if last {
            return Ok(());
        }
    }
}

/// What a program prints, until it ends.
pub(super) fn events(
    start: impl Future<Output = Result<ExecHandle, String>> + Send + 'static,
) -> BoxStream<'static, Result<GuestEvent, String>> {
    let started = async move {
        match start.await {
            Ok(handle) => {
                let first = GuestEvent::Started {
                    exec_id: handle.exec_id.clone(),
                };
                stream::iter([Ok(first)]).chain(follow(handle)).boxed()
            }
            Err(error) => stream::iter([Err(error)]).boxed(),
        }
    };
    stream::once(started).flatten().boxed()
}

fn follow(handle: ExecHandle) -> impl futures_util::Stream<Item = Result<GuestEvent, String>> {
    stream::unfold(handle, |mut handle| async move {
        let event = match handle.next_event().await? {
            ExecEvent::Output {
                stream: Stream::Stdout,
                data,
                ..
            } => GuestEvent::Stdout(data.into()),
            ExecEvent::Output { data, .. } => GuestEvent::Stderr(data.into()),
            ExecEvent::Exit(exit) => GuestEvent::Exit {
                code: exit.code,
                signal: exit.signal,
            },
            ExecEvent::Lost { reason } => GuestEvent::Lost(reason),
        };
        Some((Ok(event), handle))
    })
}
