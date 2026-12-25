//! The browser and desktop control in a process of their own. Started by the
//! host, which passes the browser profile and keeps the frames of the
//! screencast. Everything that decides what may be done stays with the host.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use futures_util::stream::BoxStream;
use serde_json::Value;
use windagent_browser::{BrowserManager, LaunchOptions};
use windagent_desktop_api::{
    BrowserHandler, BrowserServer, ControlHandler, ControlServer, DesktopControl as _,
    DesktopHostClient, HostFrames, HostUpdates,
};
use windagent_desktop_control::LocalDesktop;
use windagent_service::{Caller, Failure, Handler};
use windagent_service_process::Peer;

struct Program {
    manager: Arc<BrowserManager>,
    browser: Arc<BrowserServer>,
    control: Arc<ControlServer>,
    browser_calls: BrowserHandler,
    control_calls: ControlHandler,
}

impl Handler for Program {
    fn call(
        &self,
        method: &str,
        params: &Value,
    ) -> Option<BoxFuture<'static, Result<Value, Failure>>> {
        self.browser_calls
            .call(method, params)
            .or_else(|| self.control_calls.call(method, params))
    }

    fn open(
        &self,
        method: &str,
        params: &Value,
    ) -> Option<BoxStream<'static, Result<Value, Failure>>> {
        self.control_calls.open(method, params)
    }

    fn post(&self, method: &str, params: &Value) -> bool {
        self.browser_calls.post(method, params)
    }

    fn busy(&self) -> bool {
        self.manager.is_open() || self.browser.researching() || self.control.watching()
    }
}

fn program(peer: Arc<Peer>, options: LaunchOptions) -> Arc<dyn Handler> {
    // This process is the one that measures the screen.
    LocalDesktop.prepare();
    let peer: Arc<dyn Caller> = peer;
    let host = Arc::new(DesktopHostClient(peer));
    let manager = BrowserManager::new(options);
    manager.set_sink(Arc::new(HostUpdates(Arc::clone(&host))));
    manager.set_frame_store(HostFrames::new(Arc::clone(&host)));
    let browser = BrowserServer::new(manager.shared(), host);
    let control = ControlServer::new(Arc::new(LocalDesktop));
    Arc::new(Program {
        browser_calls: BrowserHandler(Arc::clone(&browser) as _),
        control_calls: ControlHandler(Arc::clone(&control) as _),
        manager,
        browser,
        control,
    })
}

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let options = match (args.next(), args.next()) {
        (Some(flag), Some(folder)) if flag == "--browser-profile" => {
            let folder = PathBuf::from(folder);
            match args.next() {
                // For tests: no window.
                Some(flag) if flag == "--headless" => LaunchOptions::headless(folder),
                _ => LaunchOptions::persistent(folder),
            }
        }
        _ => {
            eprintln!("this program is started by WindAgent with --browser-profile <folder>");
            return ExitCode::from(2);
        }
    };
    windagent_service_process::main(|peer| program(peer, options))
}
