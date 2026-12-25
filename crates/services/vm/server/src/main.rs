//! Virtual machines in a process of their own. Started by the host, which
//! passes the folders and answers for the sessions. Machines go on without it,
//! and it goes on without a host for as long as one of them runs.

// No console window: nobody waits for this process.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use futures_util::stream::BoxStream;
use serde_json::Value;
use windagent_service::{Failure, Handler};
use windagent_service_process::Link;
use windagent_vm::VmRoot;
use windagent_vm_api::VmHostClient;
use windagent_vm_core::front::Front;
use windagent_vm_core::service::VmService;

/// How long it waits for a next host when no machine runs: a restart of the
/// app takes less.
const ALONE: Duration = Duration::from_secs(60);

struct Program {
    service: Arc<VmService>,
    calls: Box<dyn Handler>,
}

impl Handler for Program {
    fn call(
        &self,
        method: &str,
        params: &Value,
    ) -> Option<BoxFuture<'static, Result<Value, Failure>>> {
        self.calls.call(method, params)
    }

    fn open(
        &self,
        method: &str,
        params: &Value,
    ) -> Option<BoxStream<'static, Result<Value, Failure>>> {
        self.calls.open(method, params)
    }

    fn post(&self, method: &str, params: &Value) -> bool {
        self.calls.post(method, params)
    }

    fn busy(&self) -> bool {
        self.service.any_running()
    }
}

fn program(link: Arc<Link>, root: VmRoot) -> Arc<dyn Handler> {
    // The host sends its settings before the first call.
    let service = Arc::new(VmService::open(root, None));
    let front = Front::new(Arc::clone(&service), Arc::new(VmHostClient(link)));
    Arc::new(Program {
        service,
        calls: Box::new(front.handler()),
    })
}

fn folders(args: impl IntoIterator<Item = OsString>) -> Option<VmRoot> {
    let (mut data, mut runtime) = (None, None);
    let mut args = args.into_iter();
    while let Some(flag) = args.next() {
        let slot = match flag.to_str() {
            Some("--data-root") => &mut data,
            Some("--runtime-root") => &mut runtime,
            _ => continue,
        };
        *slot = args.next().map(PathBuf::from);
    }
    Some(VmRoot::with_runtime_root(data?, runtime?))
}

fn main() -> ExitCode {
    let Some(root) = folders(std::env::args_os().skip(1)) else {
        eprintln!(
            "this program is started by WindAgent with --data-root <folder> --runtime-root <folder>"
        );
        return ExitCode::from(2);
    };
    windagent_service_process::main_detached(ALONE, |link| program(link, root))
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use serde_json::json;

    use super::*;

    struct RecordingHandler {
        posts: Arc<Mutex<Vec<(String, Value)>>>,
    }

    impl Handler for RecordingHandler {
        fn call(
            &self,
            _method: &str,
            _params: &Value,
        ) -> Option<BoxFuture<'static, Result<Value, Failure>>> {
            None
        }

        fn post(&self, method: &str, params: &Value) -> bool {
            self.posts
                .lock()
                .expect("posts")
                .push((method.to_string(), params.clone()));
            true
        }
    }

    #[test]
    fn program_forwards_post_notifications() {
        let dir = std::env::temp_dir().join(format!("wa-vm-server-post-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let posts = Arc::new(Mutex::new(Vec::new()));
        let program = Program {
            service: Arc::new(VmService::open(VmRoot::new(dir.clone()), None)),
            calls: Box::new(RecordingHandler {
                posts: Arc::clone(&posts),
            }),
        };
        let params = json!(["run-42"]);
        assert!(program.post("OwnMachines.cancel_run", &params));
        let recorded = posts.lock().expect("posts");
        assert_eq!(
            recorded.as_slice(),
            &[("OwnMachines.cancel_run".to_string(), params)]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
