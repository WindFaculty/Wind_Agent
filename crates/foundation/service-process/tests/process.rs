//! The whole path with a real child process: this test program starts itself
//! again as the service.

#![cfg(windows)]

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::future::BoxFuture;
use futures_util::stream::BoxStream;
use futures_util::{FutureExt as _, StreamExt as _};
use serde_json::Value;
use tokio::sync::watch;
use tokio::time::timeout;
use windagent_platform::supervisor::{ManagedEnv, ProcessSupervisor};
use windagent_service::{CallError, Failure, Handler, service};
use windagent_service_process::{
    Service, ServiceConfig, ServiceState, ServiceStatus, Start, main_detached, run,
};

const LIMIT: Duration = Duration::from_secs(30);

service! {
    /// What the test service does.
    trait Work, client WorkClient, handler WorkHandler {
        calls {
            fn pid(&self) -> Result<u32, String>;
            fn join(&self, left: String, right: String) -> Result<String, String>;
            fn refuse(&self, reason: String) -> Result<(), Refused>;
            /// Asks the host and passes its answer on.
            fn ask_host(&self, question: String) -> Result<String, String>;
            /// Never answers; the host learns when it is cancelled.
            fn hang(&self) -> Result<(), String>;
            fn crash(&self) -> Result<(), CallError>;
            fn too_large(&self) -> Result<String, CallError>;
        }
        streams {
            /// Counts to `to`, or without end.
            fn count(&self, to: Option<u32>) -> Result<u32, String>;
        }
        posts {
            fn remember(&self, word: String);
        }
    }
}

service! {
    /// What the service asks its host.
    trait Host, client HostClient, handler HostHandler {
        calls {
            fn answer(&self, question: String) -> Result<String, String>;
        }
        posts {
            fn saw(&self, what: String);
        }
    }
}

#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
enum Refused {
    Because(String),
    Call(CallError),
}

impl From<CallError> for Refused {
    fn from(error: CallError) -> Self {
        Self::Call(error)
    }
}

struct RealWork {
    host: HostClient,
    words: Mutex<Vec<String>>,
}

/// Busy while its last word is `busy`.
struct Detached(Arc<RealWork>, WorkHandler);

impl Handler for Detached {
    fn call(
        &self,
        method: &str,
        params: &Value,
    ) -> Option<BoxFuture<'static, Result<Value, Failure>>> {
        self.1.call(method, params)
    }

    fn post(&self, method: &str, params: &Value) -> bool {
        self.1.post(method, params)
    }

    fn busy(&self) -> bool {
        self.0
            .words
            .lock()
            .unwrap()
            .last()
            .is_some_and(|word| word == "busy")
    }
}

/// Tells the host when it is dropped.
struct Farewell<'a>(&'a HostClient, &'static str);

impl Drop for Farewell<'_> {
    fn drop(&mut self) {
        self.0.saw(self.1.to_string());
    }
}

impl Work for RealWork {
    fn pid(&self) -> BoxFuture<'_, Result<u32, String>> {
        async { Ok(std::process::id()) }.boxed()
    }

    fn join(&self, left: String, right: String) -> BoxFuture<'_, Result<String, String>> {
        async move {
            let words = self.words.lock().unwrap().join(",");
            Ok(format!("{left}{right}[{words}]"))
        }
        .boxed()
    }

    fn refuse(&self, reason: String) -> BoxFuture<'_, Result<(), Refused>> {
        async move { Err(Refused::Because(reason)) }.boxed()
    }

    fn ask_host(&self, question: String) -> BoxFuture<'_, Result<String, String>> {
        self.host.answer(question)
    }

    fn hang(&self) -> BoxFuture<'_, Result<(), String>> {
        async {
            let _farewell = Farewell(&self.host, "cancelled");
            self.host.saw("hanging".into());
            std::future::pending().await
        }
        .boxed()
    }

    fn crash(&self) -> BoxFuture<'_, Result<(), CallError>> {
        async {
            eprintln!("out of coffee");
            std::process::exit(7);
        }
        .boxed()
    }

    fn too_large(&self) -> BoxFuture<'_, Result<String, CallError>> {
        async { Ok("x".repeat(windagent_ipc_max() + 1)) }.boxed()
    }

    fn count(&self, to: Option<u32>) -> BoxStream<'static, Result<u32, String>> {
        let host = HostClient(Arc::clone(&self.host.0));
        let numbers =
            futures_util::stream::unfold((0, Arc::new(host)), move |(n, host)| async move {
                if to == Some(n) {
                    return None;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
                Some((Ok(n), (n + 1, host)))
            });
        let host = HostClient(Arc::clone(&self.host.0));
        let ended = StreamEnd(host);
        numbers
            .map(move |n| {
                let _ = &ended;
                n
            })
            .boxed()
    }

    fn remember(&self, word: String) {
        self.words.lock().unwrap().push(word);
    }
}

struct StreamEnd(HostClient);

impl Drop for StreamEnd {
    fn drop(&mut self) {
        self.0.saw("stream dropped".into());
    }
}

fn windagent_ipc_max() -> usize {
    windagent_ipc::MAX_FRAME_BYTES
}

/// The service process.
#[test]
#[ignore = "started by the other tests"]
fn service_main() {
    if std::env::var_os("SERVICE_PROCESS_TEST").is_none() {
        return;
    }
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime
        .block_on(run(|peer| {
            Arc::new(WorkHandler(Arc::new(RealWork {
                host: HostClient(peer),
                words: Mutex::default(),
            })))
        }))
        .unwrap();
}

/// The service process that outlives its hosts.
#[test]
#[ignore = "started by the other tests"]
fn detached_main() {
    if std::env::var_os("SERVICE_PROCESS_TEST").is_none() {
        return;
    }
    let _ = main_detached(Duration::from_millis(400), |link| {
        let work = Arc::new(RealWork {
            host: HostClient(link),
            words: Mutex::default(),
        });
        Arc::new(Detached(Arc::clone(&work), WorkHandler(work)))
    });
}

struct RealHost(watch::Sender<Vec<String>>);

impl Host for RealHost {
    fn answer(&self, question: String) -> BoxFuture<'_, Result<String, String>> {
        async move { Ok(format!("{question}? yes")) }.boxed()
    }

    fn saw(&self, what: String) {
        self.0.send_modify(|seen| seen.push(what));
    }
}

struct Fixture {
    service: Arc<Service>,
    work: WorkClient,
    seen: watch::Receiver<Vec<String>>,
    starts: Arc<AtomicU32>,
    _processes: Arc<ProcessSupervisor>,
}

fn fixture(start: Start) -> Fixture {
    fixture_that(start, || std::future::ready(()).boxed())
}

/// `greet` is the last thing the host does before the service counts as running.
fn fixture_that(
    start: Start,
    greet: impl Fn() -> BoxFuture<'static, ()> + Send + Sync + 'static,
) -> Fixture {
    let processes = Arc::new(ProcessSupervisor::new());
    let detached = matches!(start, Start::Detached { .. });
    let main = if detached {
        "detached_main"
    } else {
        "service_main"
    };
    let config = ServiceConfig {
        name: "work",
        program: std::env::current_exe().unwrap(),
        // Behind `--` the test program takes the door for names of tests.
        args: ["--exact", "--ignored", "--nocapture", "--", main]
            .map(String::from)
            .to_vec(),
        env: ManagedEnv::new().plain("SERVICE_PROCESS_TEST", "1"),
        start,
    };
    let (send, seen) = watch::channel(Vec::new());
    let starts = Arc::new(AtomicU32::new(0));
    let counted = Arc::clone(&starts);
    let service = Service::new(
        config,
        Arc::clone(&processes),
        Arc::new(HostHandler(Arc::new(RealHost(send)))),
        move |peer| {
            let run = counted.fetch_add(1, Ordering::SeqCst) + 1;
            let greeting = greet();
            Box::pin(async move {
                WorkClient(peer).remember(format!("run {run}"));
                greeting.await;
                Ok(())
            })
        },
    );
    Fixture {
        work: WorkClient(Arc::clone(&service) as _),
        service,
        seen,
        starts,
        _processes: processes,
    }
}

const ON_DEMAND: Start = Start::OnDemand {
    idle: Duration::from_secs(600),
};

async fn until(
    status: &mut watch::Receiver<ServiceStatus>,
    wanted: impl Fn(&ServiceStatus) -> bool,
) -> ServiceStatus {
    timeout(LIMIT, status.wait_for(|status| wanted(status)))
        .await
        .expect("status in time")
        .expect("service")
        .clone()
}

async fn saw(fixture: &mut Fixture, what: &str) {
    timeout(
        LIMIT,
        fixture
            .seen
            .wait_for(|seen| seen.iter().any(|one| one == what)),
    )
    .await
    .unwrap_or_else(|_| panic!("the host never saw {what}"))
    .expect("host");
}

#[tokio::test]
async fn calls_streams_and_questions_cross_the_process() {
    let mut fixture = fixture(ON_DEMAND);
    let work = &fixture.work;
    assert_eq!(
        fixture.service.status().borrow().state,
        ServiceState::Stopped
    );

    let pid = timeout(LIMIT, work.pid()).await.unwrap().unwrap();
    assert_ne!(pid, std::process::id());
    let status = fixture.service.status().borrow().clone();
    assert_eq!(
        (status.state, status.pid),
        (ServiceState::Running, Some(pid))
    );

    // What it was told at the start and later posts come before the call.
    work.remember("later".into());
    let joined = work.join("a".into(), "ệ".into()).await.unwrap();
    assert_eq!(joined, "aệ[run 1,later]");
    assert_eq!(work.ask_host("ready".into()).await.unwrap(), "ready? yes");
    let refused = work.refuse("no".into()).await.unwrap_err();
    assert_eq!(refused, Refused::Because("no".into()));
    let error = work.too_large().await.unwrap_err();
    assert!(matches!(error, CallError::Broken(_)), "{error:?}");

    let numbers: Vec<_> = work.count(Some(300)).map(Result::unwrap).collect().await;
    assert_eq!(numbers, (0..300).collect::<Vec<_>>());

    // Dropping the reader or the call reaches the service.
    let mut endless = work.count(None);
    assert_eq!(endless.next().await, Some(Ok(0)));
    fixture.seen.borrow_and_update();
    drop(endless);
    saw(&mut fixture, "stream dropped").await;
    let hanging = WorkClient(Arc::clone(&fixture.service) as _);
    let hanging = tokio::spawn(async move { hanging.hang().await });
    saw(&mut fixture, "hanging").await;
    hanging.abort();
    saw(&mut fixture, "cancelled").await;

    fixture.service.stop().await;
    assert_eq!(
        fixture.service.status().borrow().state,
        ServiceState::Stopped
    );
    let error = fixture.work.crash().await.unwrap_err();
    assert!(matches!(error, CallError::Unavailable(_)), "{error:?}");
}

#[tokio::test]
async fn a_crash_fails_the_call_in_progress_and_the_next_call_works() {
    let fixture = fixture(ON_DEMAND);
    let mut status = fixture.service.status();
    let first = fixture.work.pid().await.unwrap();

    let mut endless = fixture.work.count(None);
    assert_eq!(endless.next().await, Some(Ok(0)));
    // Not repeated by itself: the work may have been done.
    let error = fixture.work.crash().await.unwrap_err();
    assert!(matches!(error, CallError::Lost(_)), "{error:?}");
    let rest: Vec<_> = timeout(LIMIT, endless.collect()).await.unwrap();
    assert!(
        rest.last().unwrap().is_err(),
        "a cut stream ends with an error"
    );

    let crashed = until(&mut status, |status| status.crashes == 1).await;
    assert_eq!(crashed.state, ServiceState::Restarting);
    let second = timeout(LIMIT, fixture.work.pid()).await.unwrap().unwrap();
    assert_ne!(first, second);
    let joined = fixture
        .work
        .join(String::new(), String::new())
        .await
        .unwrap();
    assert_eq!(joined, "[run 2]", "a new process is told again");
}

#[tokio::test]
async fn a_service_that_must_run_starts_again_without_a_call() {
    let fixture = fixture(Start::Always);
    let mut status = fixture.service.status();
    fixture.service.keep_running();
    let first = until(&mut status, |status| status.state == ServiceState::Running).await;

    let error = fixture.work.crash().await.unwrap_err();
    assert!(matches!(error, CallError::Lost(_)), "{error:?}");
    let second = until(&mut status, |status| {
        status.state == ServiceState::Running && status.pid != first.pid
    })
    .await;
    assert_eq!(second.crashes, 1);
    let why = second.error.unwrap();
    assert!(
        why.contains("out of coffee") || why.contains("connection closed"),
        "{why}"
    );
    assert_eq!(fixture.starts.load(Ordering::SeqCst), 2);
    fixture.service.stop().await;
    assert_eq!(status.borrow().state, ServiceState::Stopped);
}

#[tokio::test]
async fn a_program_that_is_not_there_is_reported_and_tried_again_later() {
    let processes = Arc::new(ProcessSupervisor::new());
    let config = ServiceConfig {
        name: "missing",
        program: std::env::temp_dir().join("windagent-no-such-service.exe"),
        args: Vec::new(),
        env: ManagedEnv::new(),
        start: ON_DEMAND,
    };
    let (send, _seen) = watch::channel(Vec::new());
    let host = Arc::new(HostHandler(Arc::new(RealHost(send))));
    let service = Service::new(config, processes, host, |_| Box::pin(async { Ok(()) }));
    let work = WorkClient(Arc::clone(&service) as _);
    for crashes in 1..=2 {
        let error = timeout(LIMIT, work.crash()).await.unwrap().unwrap_err();
        assert!(matches!(error, CallError::Unavailable(_)), "{error:?}");
        assert_eq!(service.status().borrow().crashes, crashes);
    }
}

#[tokio::test]
async fn an_unused_service_is_stopped_and_comes_back() {
    let fixture = fixture(Start::OnDemand {
        idle: Duration::from_secs(1),
    });
    let mut status = fixture.service.status();
    let first = fixture.work.pid().await.unwrap();
    let stopped = until(&mut status, |status| status.state == ServiceState::Stopped).await;
    assert_eq!((stopped.crashes, stopped.error), (0, None));
    let second = fixture.work.pid().await.unwrap();
    assert_ne!(first, second);
}

fn detached(folder: &std::path::Path) -> Fixture {
    fixture(Start::Detached {
        door: folder.join("work.door"),
        inherit: &[],
    })
}

/// The host goes away without a word, as when it is killed.
fn vanish(fixture: Fixture) {
    drop(fixture);
}

fn is_running(pid: u32) -> bool {
    windagent_platform::job::is_process_alive(pid)
}

async fn ends(pid: u32) {
    timeout(LIMIT, async {
        while is_running(pid) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the process ends");
}

#[tokio::test]
async fn a_detached_service_goes_on_with_the_next_host() {
    let folder = tempfile::tempdir().unwrap();
    let first = detached(folder.path());
    let pid = timeout(LIMIT, first.work.pid()).await.unwrap().unwrap();
    first.work.remember("busy".into());
    assert_eq!(
        first.work.join(String::new(), String::new()).await.unwrap(),
        "[run 1,busy]"
    );
    vanish(first);

    // Longer than it stays without a host when it has nothing to do.
    tokio::time::sleep(Duration::from_secs(1)).await;
    let second = detached(folder.path());
    let joined = second.work.join(String::new(), String::new());
    assert_eq!(
        timeout(LIMIT, joined).await.unwrap().unwrap(),
        "[run 1,busy,run 1]",
        "the same process, told again by its new host"
    );
    assert_eq!(second.service.status().borrow().pid, Some(pid));
    assert_eq!(
        second.work.ask_host("new".into()).await.unwrap(),
        "new? yes"
    );

    // A stopping host leaves a busy service and ends one with nothing to do.
    second.work.remember("busy".into());
    second.work.pid().await.unwrap();
    second.service.stop().await;
    assert!(is_running(pid));
    let third = detached(folder.path());
    assert_eq!(third.work.pid().await.unwrap(), pid);
    third.service.stop().await;
    assert!(!is_running(pid));
    assert!(!folder.path().join("work.door").exists());
}

/// The system gives numbers of ended processes to new ones.
#[tokio::test]
async fn a_door_left_by_an_ended_process_does_not_hurt_the_next_owner_of_its_number() {
    let (mine, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let theirs = detached(other.path());
    let pid = timeout(LIMIT, theirs.work.pid()).await.unwrap().unwrap();
    let door = std::fs::read(other.path().join("work.door")).unwrap();
    let mut door: Value = serde_json::from_slice(&door).unwrap();
    door["began"] = 1.into();
    std::fs::write(mine.path().join("work.door"), door.to_string()).unwrap();

    let ours = detached(mine.path());
    let new = timeout(LIMIT, ours.work.pid()).await.unwrap().unwrap();
    assert_ne!(new, pid);
    assert_eq!(theirs.work.pid().await.unwrap(), pid, "still the same one");
    ours.service.stop().await;
    theirs.service.stop().await;
}

/// It stops while it is still greeting a service that was there before it.
#[tokio::test]
async fn a_host_that_stops_while_taking_over_leaves_the_service() {
    let folder = tempfile::tempdir().unwrap();
    let first = detached(folder.path());
    let pid = timeout(LIMIT, first.work.pid()).await.unwrap().unwrap();
    first.work.remember("busy".into());
    first.work.pid().await.unwrap();
    vanish(first);

    let door = Start::Detached {
        door: folder.path().join("work.door"),
        inherit: &[],
    };
    let greeting = Arc::new(tokio::sync::Notify::new());
    let begun = Arc::clone(&greeting);
    let slow = fixture_that(door, move || {
        let begun = Arc::clone(&begun);
        Box::pin(async move {
            begun.notify_one();
            std::future::pending().await
        })
    });
    slow.service.keep_running();
    timeout(LIMIT, greeting.notified()).await.unwrap();
    slow.service.stop().await;
    assert!(is_running(pid));

    let last = detached(folder.path());
    assert_eq!(timeout(LIMIT, last.work.pid()).await.unwrap().unwrap(), pid);
    last.service.stop().await;
}

#[tokio::test]
async fn a_detached_service_without_host_and_work_ends() {
    let folder = tempfile::tempdir().unwrap();
    let fixture = detached(folder.path());
    let pid = timeout(LIMIT, fixture.work.pid()).await.unwrap().unwrap();
    vanish(fixture);
    ends(pid).await;
}

#[tokio::test]
async fn a_detached_service_that_crashes_is_started_again() {
    let folder = tempfile::tempdir().unwrap();
    let fixture = detached(folder.path());
    let mut status = fixture.service.status();
    fixture.service.keep_running();
    let first = until(&mut status, |status| status.state == ServiceState::Running).await;
    let error = fixture.work.crash().await.unwrap_err();
    assert!(matches!(error, CallError::Lost(_)), "{error:?}");
    let second = until(&mut status, |status| {
        status.state == ServiceState::Running && status.pid != first.pid
    })
    .await;
    assert_eq!(second.error.as_deref(), Some("it ended with code 7"));
    fixture.service.stop().await;
    assert!(!is_running(second.pid.unwrap()));
}
