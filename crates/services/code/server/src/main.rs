//! Code graph and language servers in a process of their own. Started by the
//! host, which passes the profile folder and answers for the workspaces.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::Value;
use windagent_code::host::CodeHost;
use windagent_code::remote::RemoteHost;
use windagent_code::service::CodeCore;
use windagent_code_api::{CodeHandler, HostFiles as _, HostFilesClient, LspSettings};
use windagent_platform::supervisor::{ProcessSupervisor, SupervisorAudit};
use windagent_service::{Caller, Failure, Handler};
use windagent_service_process::Peer;

/// Process records go to the audit log of the host.
struct HostAudit(HostFilesClient);

impl SupervisorAudit for HostAudit {
    fn append_process(&self, data: Value) {
        self.0.record_process(data);
    }
}

struct Program {
    core: Arc<CodeCore>,
    calls: CodeHandler,
}

impl Handler for Program {
    fn call(
        &self,
        method: &str,
        params: &Value,
    ) -> Option<BoxFuture<'static, Result<Value, Failure>>> {
        self.calls.call(method, params)
    }

    fn busy(&self) -> bool {
        self.core.busy()
    }
}

fn program(peer: Arc<Peer>, profile_root: PathBuf) -> Arc<dyn Handler> {
    let peer: Arc<dyn Caller> = peer;
    let audit = Arc::new(HostAudit(HostFilesClient(Arc::clone(&peer))));
    let host: Arc<dyn CodeHost> = Arc::new(RemoteHost::new(HostFilesClient(peer), profile_root));
    let core = CodeCore::new(
        host,
        Arc::new(ProcessSupervisor::with_audit(audit)),
        // The host sends its settings before the first call.
        LspSettings::default(),
    );
    Arc::new(Program {
        calls: CodeHandler(Arc::clone(&core) as _),
        core,
    })
}

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let profile_root = match (args.next(), args.next()) {
        (Some(flag), Some(folder)) if flag == "--profile-root" => PathBuf::from(folder),
        _ => {
            eprintln!("this program is started by WindAgent with --profile-root <folder>");
            return ExitCode::from(2);
        }
    };
    windagent_service_process::main(|peer| program(peer, profile_root))
}
