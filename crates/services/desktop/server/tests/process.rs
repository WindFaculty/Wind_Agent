//! The real program with a real headless browser: a page goes there and back,
//! and the browser dies with the service.

#![cfg(windows)]

use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;
use windagent_desktop_api::{
    Browser as _, BrowserClient, BrowserHost, BrowserRunState, BrowserUpdate, BrowserUpdateSink,
    DesktopHostHandler, FrameStore, RemoteBrowser,
};
use windagent_platform::supervisor::{ManagedEnv, ProcessSupervisor};
use windagent_service_process::{Service, ServiceConfig, Start};
use windagent_types::{ContentRef, SessionId};

#[derive(Default)]
struct Kept {
    frames: Mutex<usize>,
    states: Mutex<Vec<BrowserRunState>>,
}

impl FrameStore for Kept {
    fn put_frame<'a>(&'a self, _: &'a [u8]) -> BoxFuture<'a, Result<Option<ContentRef>, String>> {
        Box::pin(async move {
            *self.frames.lock().unwrap() += 1;
            Ok(Some(ContentRef::new("frame")))
        })
    }
    fn remove_frame(&self, _: &ContentRef) {}
}

impl BrowserUpdateSink for Kept {
    fn send(&self, update: BrowserUpdate) {
        self.states.lock().unwrap().push(update.state);
    }
}

fn page() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("listen");
    let address = listener.local_addr().expect("address");
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            std::thread::spawn(move || {
                let _ = stream.read(&mut [0; 2048]);
                // It keeps painting, so that the screencast has frames to send.
                let body = "<title>Trang thử</title><button>Gửi</button><p id=n></p>\
                            <script>setInterval(()=>n.textContent=Date.now(),100)</script>";
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            });
        }
    });
    format!("http://{address}/")
}

/// Edge processes that use `profile`.
fn edges(profile: &str) -> usize {
    let query = format!(
        "@(Get-CimInstance Win32_Process -Filter \"Name = 'msedge.exe'\" | \
         Where-Object {{ $_.CommandLine -like '*{profile}*' }}).Count"
    );
    let output = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", &query])
        .output()
        .expect("powershell");
    String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .expect("a count")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_opens_in_the_service_and_the_browser_dies_with_it() {
    let folder = tempfile::tempdir().expect("folder");
    let name = folder
        .path()
        .file_name()
        .expect("name")
        .to_string_lossy()
        .into_owned();
    let env = [
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramData",
        "SystemDrive",
    ]
    .into_iter()
    .filter_map(|key| Some((key, std::env::var(key).ok()?)))
    .fold(ManagedEnv::new(), |env, (key, value)| env.plain(key, value));
    let kept = Arc::new(Kept::default());
    let host = BrowserHost::new(Arc::clone(&kept) as _, Arc::clone(&kept) as _);
    let started = Arc::clone(&host);
    let service = Service::new(
        ServiceConfig {
            name: "desktop",
            program: env!("CARGO_BIN_EXE_windagent-desktop-service").into(),
            args: vec![
                "--browser-profile".into(),
                folder.path().join("profile").to_string_lossy().into_owned(),
                "--headless".into(),
            ],
            env,
            start: Start::OnDemand {
                idle: Duration::from_secs(600),
            },
        },
        Arc::new(ProcessSupervisor::new()),
        Arc::new(DesktopHostHandler(Arc::clone(&host) as _)),
        move |peer| {
            let host = Arc::clone(&started);
            Box::pin(async move {
                host.watch_connection(async move { peer.drained().await })
                    .await;
                Ok(())
            })
        },
    );
    let browser = RemoteBrowser::new(BrowserClient(Arc::clone(&service) as _), || true, &host);
    let session = SessionId::from("s".to_string());
    let cancel = CancellationToken::new();

    let opened = browser
        .open_url(&session, &page(), &cancel)
        .await
        .expect("open");
    assert_eq!(opened.title, "Trang thử");
    let snapshot = browser
        .snapshot(&session, None, &cancel)
        .await
        .expect("snapshot");
    assert!(snapshot.snapshot.find("button", "Gửi").is_some());
    let token = browser.run_cancel_token(&session).await.expect("a run");
    assert!(edges(&name) > 0);

    // The screencast of the run reaches the store of the host.
    let end = Instant::now() + Duration::from_secs(10);
    while *kept.frames.lock().unwrap() == 0 {
        assert!(Instant::now() < end, "no frame arrived");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let pid = service.status().borrow().pid.expect("running");
    let killed = Command::new("taskkill")
        .args(["/F", "/PID", &pid.to_string()])
        .output()
        .expect("taskkill");
    assert!(killed.status.success());
    let end = Instant::now() + Duration::from_secs(20);
    while edges(&name) > 0 {
        assert!(Instant::now() < end, "Edge outlived the service");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tokio::time::timeout(Duration::from_secs(2), token.cancelled())
        .await
        .expect("host observes loss without another service call");
    for _ in 0..200 {
        if kept.states.lock().unwrap().last() == Some(&BrowserRunState::Closed) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(
        kept.states.lock().unwrap().last(),
        Some(&BrowserRunState::Closed)
    );

    // The next call starts it again.
    let status = browser.status().await.expect("service restarted");
    assert!(status.installed && status.runs.is_empty());
    service.stop().await;
}
