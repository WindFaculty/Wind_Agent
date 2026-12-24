use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::{Router, extract::Query, response::Html, routing::get};
use serde::Deserialize;
use tempfile::tempdir;
use tokio_util::sync::CancellationToken;
use windagent_browser::{
    BrowserError, BrowserManager, DEFAULT_MAX_SNAPSHOT_CHARS, LaunchOptions, TabCommand,
};
use windagent_desktop_api::BrowserRunState;
use windagent_platform::edge::find_edge;
use windagent_platform::job::is_process_alive;
use windagent_types::SessionId;

#[derive(Deserialize)]
struct SearchQuery {
    q: Option<String>,
    sort: Option<String>,
}

async fn start_test_site() -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind local test site");
    let port = listener.local_addr().expect("local addr").port();

    let app = Router::new()
        .route(
            "/",
            get(|| async {
                Html(
                    r#"<!doctype html>
<html>
<head><title>Local Site Home</title></head>
<body>
  <h1>Local Site Heading</h1>
  <form action="/search" method="get">
    <select id="sort" name="sort" aria-label="Sort results">
      <option value="rel">Relevance</option>
      <option value="price">Price</option>
    </select>
    <input type="search" name="q" aria-label="Search box" placeholder="Search...">
    <button type="submit">Search</button>
  </form>
  <a href="/result">Direct Result</a>
  <div style="height: 2400px;">Tall spacer</div>
  <footer>Bottom marker</footer>
</body>
</html>"#,
                )
            }),
        )
        .route(
            "/search",
            get(|Query(query): Query<SearchQuery>| async move {
                let q = query.q.unwrap_or_default();
                let sort = query.sort.unwrap_or_else(|| "rel".to_string());
                Html(format!(
                    r#"<!doctype html>
<html>
<head><title>Search Results</title></head>
<body>
  <h1>Results for {q}</h1>
  <p>Sort: {sort}</p>
  <select id="sort-after" aria-label="Sort results">
    <option value="rel">Relevance</option>
    <option value="price">Price</option>
  </select>
  <a href="/result">Result one</a>
</body>
</html>"#
                ))
            }),
        )
        .route(
            "/search-results",
            get(|| async {
                Html(
                    r#"<!doctype html>
<html>
<head><title>Search Results</title></head>
<body>
  <div class="result">
    <a class="result__a" href="https://example.org/alpha">Alpha Title</a>
    <a class="result__snippet" href="https://example.org/alpha">Alpha snippet text.</a>
  </div>
  <div class="result">
    <a class="result__a" href="https://example.org/beta">Beta Title</a>
    <a class="result__snippet" href="https://example.org/beta">Beta snippet text.</a>
  </div>
  <div class="result">
    <a class="result__a" href="https://example.org/gamma">Gamma Title</a>
    <a class="result__snippet" href="https://example.org/gamma">Gamma snippet text.</a>
  </div>
</body>
</html>"#,
                )
            }),
        )
        .route(
            "/search-empty",
            get(|| async {
                Html(
                    r#"<!doctype html>
<html>
<head><title>No Results</title></head>
<body><p>Nothing matched this query.</p></body>
</html>"#,
                )
            }),
        )
        .route(
            "/result",
            get(|| async {
                Html(
                    r#"<!doctype html>
<html>
<head><title>Result Page</title></head>
<body>
  <h1>Result One</h1>
  <p>Arrived at result page.</p>
</body>
</html>"#,
                )
            }),
        )
        .route(
            "/active",
            get(|| async {
                Html(
                    r#"<!doctype html>
<html>
<head><title>Continuous Activity</title></head>
<body>
  <h1>Busy Page</h1>
  <div id="tick">0</div>
  <script>
    let n = 0;
    setInterval(() => {
      n += 1;
      const el = document.getElementById('tick');
      el.setAttribute('data-tick', String(n));
      fetch('/ping?n=' + n).catch(() => {});
    }, 100);
  </script>
</body>
</html>"#,
                )
            }),
        )
        .route("/ping", get(|| async { "pong" }))
        .route(
            "/big",
            get(|| async {
                let mut items = String::new();
                for i in 1..=250 {
                    items.push_str(&format!("<li><a href=\"/result\">Item number {i} for snapshot capping test</a></li>"));
                }
                Html(format!(
                    "<!doctype html><html><head><title>Big Page</title></head><body><h1>Big Heading</h1><ul>{items}</ul></body></html>"
                ))
            }),
        );

    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://127.0.0.1:{port}"), handle)
}

#[tokio::test]
async fn headless_edge_lifecycle_snapshot_actions_stale_ref_settle_job_and_busy_preflight() {
    if find_edge().is_none() {
        eprintln!("SKIPPED: Microsoft Edge (msedge.exe) is not installed on this host.");
        return;
    }

    let (base_url, server) = start_test_site().await;
    let temp = tempdir().expect("tempdir");
    let profile_dir = temp.path().join("edge-profile");
    let cancel = CancellationToken::new();
    let session_id = SessionId::from("browser-int-1");

    let manager = BrowserManager::new(LaunchOptions::headless(profile_dir.clone()));

    // 1. Launch -> first page + Job containment check.
    let open_res = manager
        .open_url(&session_id, &format!("{base_url}/"), &cancel)
        .await
        .expect("open home page");
    let launch_ms = manager.launch_ms().await.unwrap_or(0);
    println!(
        "MEASURE launch_ms={launch_ms} settle_ms={} settle_why={}",
        open_res.settle.elapsed.as_millis(),
        open_res.settle.why
    );
    assert_eq!(open_res.title, "Local Site Home");

    let (root_pid, in_job, total_alive) = manager
        .job_containment_check()
        .await
        .expect("job containment check");
    println!("MEASURE job_containment root_pid={root_pid} in_job={in_job}/{total_alive}");
    assert_eq!(in_job, total_alive, "all Edge processes must be in the Job");

    // 2. Snapshot format & ref lookup.
    let snap = manager
        .snapshot(&session_id, None, &cancel)
        .await
        .expect("snapshot home");
    println!(
        "MEASURE home_snapshot total_nodes={} emitted={} chars_before={} chars_after={}",
        snap.snapshot.total_nodes,
        snap.snapshot.emitted_nodes,
        snap.snapshot.chars_before,
        snap.snapshot.chars_after
    );
    assert!(snap.snapshot.text.contains("[e1] RootWebArea"));
    assert!(
        snap.snapshot
            .text
            .contains("heading \"Local Site Heading\"")
    );
    assert!(snap.snapshot.chars_after <= DEFAULT_MAX_SNAPSHOT_CHARS);

    let search_box = snap
        .snapshot
        .find("searchbox", "Search box")
        .or_else(|| snap.snapshot.find("textbox", "Search box"))
        .expect("search box ref");

    // 3. Type into search box + press Enter.
    manager
        .type_text(&session_id, &search_box.label, "windagent", false, &cancel)
        .await
        .expect("type search query");
    let pressed = manager
        .press_key(&session_id, "Enter", &cancel)
        .await
        .expect("press Enter");
    // The form navigation starts asynchronously after key-up, so the action
    // result can still carry the previous URL; wait for it to land.
    let mut pressed_url = pressed.url;
    let deadline = Instant::now() + Duration::from_secs(10);
    while !pressed_url.contains("/search") && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
        if let Ok(tabs) = manager.tabs(&session_id, TabCommand::List, &cancel).await
            && let Some(tab) = tabs.tabs.iter().find(|tab| tab.active)
        {
            pressed_url.clone_from(&tab.url);
        }
    }
    assert!(pressed_url.contains("/search"), "url={pressed_url}");

    // 4. Stale ref after navigation without taking a new snapshot -> clear error.
    let stale_err = manager
        .click(&session_id, &search_box.label, &cancel)
        .await
        .expect_err("stale ref must fail after navigation");
    assert!(
        matches!(stale_err, BrowserError::StaleRef { .. }),
        "expected StaleRef, got: {stale_err}"
    );
    assert!(stale_err.to_string().contains("browser_snapshot"));

    // 5. Snapshot on search page, select option, scroll, click link, back.
    let snap_search = manager
        .snapshot(&session_id, None, &cancel)
        .await
        .expect("snapshot search");
    let select_ref = snap_search
        .snapshot
        .find("combobox", "Sort results")
        .expect("combobox ref");
    let selected = manager
        .select(&session_id, &select_ref.label, "price", &cancel)
        .await
        .expect("select price");
    assert_eq!(selected.selected.as_deref(), Some("price"));

    let scroll_down = manager
        .scroll(&session_id, false, 500, &cancel)
        .await
        .expect("scroll down");
    assert!(scroll_down.scroll.is_some());

    let result_link = snap_search
        .snapshot
        .find("link", "Result one")
        .expect("result link");
    let clicked = manager
        .click(&session_id, &result_link.label, &cancel)
        .await
        .expect("click Result one");
    assert!(clicked.url.contains("/result"), "url={}", clicked.url);

    let back_res = manager.back(&session_id, &cancel).await.expect("back");
    assert!(back_res.url.contains("/search"), "url={}", back_res.url);

    // 6. Screenshot + tabs.
    let shot = manager
        .screenshot(&session_id, &cancel)
        .await
        .expect("screenshot");
    assert!(shot.png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

    let tabs_new = manager
        .tabs(&session_id, TabCommand::New, &cancel)
        .await
        .expect("new tab");
    assert_eq!(tabs_new.tabs.len(), 2);
    let tabs_switch = manager
        .tabs(&session_id, TabCommand::Switch(0), &cancel)
        .await
        .expect("switch tab 0");
    assert!(tabs_switch.tabs[0].active);
    let tabs_close = manager
        .tabs(&session_id, TabCommand::Close(Some(1)), &cancel)
        .await
        .expect("close tab 1");
    assert_eq!(tabs_close.tabs.len(), 1);

    // 7. Snapshot capping (big page + smaller cap parameter).
    manager
        .open_url(&session_id, &format!("{base_url}/big"), &cancel)
        .await
        .expect("open big page");
    let big_snap = manager
        .snapshot(&session_id, Some(1_200), &cancel)
        .await
        .expect("capped snapshot");
    println!(
        "MEASURE big_snapshot chars_before={} chars_after={}",
        big_snap.snapshot.chars_before, big_snap.snapshot.chars_after
    );
    assert!(big_snap.snapshot.chars_before > 1_200);
    assert!(big_snap.snapshot.chars_after <= 1_200);
    assert!(big_snap.snapshot.text.contains("chars truncated"));

    // 8. Settle cap on continuous activity page.
    let active_res = manager
        .open_url(&session_id, &format!("{base_url}/active"), &cancel)
        .await
        .expect("open active page");
    println!(
        "MEASURE active_settle why={} elapsed_ms={}",
        active_res.settle.why,
        active_res.settle.elapsed.as_millis()
    );
    assert_eq!(active_res.settle.why, "cap");
    assert!(active_res.settle.elapsed >= Duration::from_millis(4_500));

    // 9. Busy-profile preflight: second manager on same profile must fail cleanly.
    let second_manager = BrowserManager::new(LaunchOptions::headless(profile_dir.clone()));
    let busy_err = second_manager
        .open_url(
            &SessionId::from("second-sess"),
            &format!("{base_url}/"),
            &cancel,
        )
        .await
        .expect_err("second manager on same profile must detect busy profile");
    assert!(
        matches!(busy_err, BrowserError::ProfileBusy(_)),
        "expected ProfileBusy, got: {busy_err}"
    );

    // 10. Takeover / resume / stop state transitions (headless: no visible window).
    let status_before = manager.status().await;
    assert!(status_before.installed);
    assert!(status_before.running);
    assert_eq!(status_before.runs.len(), 1);
    let run_id = status_before.runs[0].run_id.clone();
    manager.takeover(&run_id).await.expect("takeover");
    assert_eq!(
        manager.status().await.runs[0].state,
        BrowserRunState::Paused
    );
    manager.resume(&run_id).await.expect("resume");
    assert_eq!(
        manager.status().await.runs[0].state,
        BrowserRunState::Running
    );

    // 11. Job Object kill closes all Edge processes and profile stays reusable.
    let killed_pids = manager
        .force_kill_job_for_test()
        .await
        .expect("force kill job");
    assert!(!killed_pids.is_empty());
    // Windows ends the killed processes asynchronously, slower under load; one
    // that escaped the Job is still alive at the deadline. A process seen dead
    // stays dead: a busy machine gives its pid to another program at once.
    // Edge's identity_helper.exe runs under a package identity, which Windows
    // keeps out of the Job; it leaves by itself once the browser is gone.
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut alive = killed_pids.clone();
    alive.retain(|pid| is_process_alive(*pid));
    while !alive.is_empty() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
        alive.retain(|pid| is_process_alive(*pid));
    }
    assert!(
        alive.is_empty(),
        "processes survived Job Object close: {alive:?}"
    );

    // Profile is immediately reusable after Job Object kill.
    let reuse_manager = Arc::clone(&second_manager);
    let reuse_res = reuse_manager
        .open_url(
            &SessionId::from("reuse-sess"),
            &format!("{base_url}/"),
            &cancel,
        )
        .await
        .expect("reuse profile after Job kill");
    assert_eq!(reuse_res.title, "Local Site Home");

    reuse_manager.shutdown().await;
    manager.shutdown().await;
    server.abort();
}

/// Timing budget only (no behavior beyond the launch itself): a shared or
/// loaded machine can take several seconds to start headless Edge, so this
/// runs on an idle machine with `--ignored`.
#[tokio::test]
#[ignore = "measurement: launch budget; run with --ignored on an idle machine"]
async fn headless_edge_launch_to_first_page_within_budget() {
    if find_edge().is_none() {
        eprintln!("SKIPPED: Microsoft Edge (msedge.exe) is not installed on this host.");
        return;
    }

    let (base_url, server) = start_test_site().await;
    let temp = tempdir().expect("tempdir");
    let profile_dir = temp.path().join("edge-profile");
    let cancel = CancellationToken::new();
    let session_id = SessionId::from("browser-int-launch-budget");
    let manager = BrowserManager::new(LaunchOptions::headless(profile_dir));

    let started = Instant::now();
    let open_res = manager
        .open_url(&session_id, &format!("{base_url}/"), &cancel)
        .await
        .expect("open home page");
    let launch_to_first_page_ms = started.elapsed().as_millis();
    assert!(
        launch_to_first_page_ms <= 3_000,
        "launch to first page took {launch_to_first_page_ms} ms (> 3000 ms)"
    );
    assert_eq!(open_res.title, "Local Site Home");

    manager.shutdown().await;
    server.abort();
}

#[tokio::test]
async fn headless_edge_extract_search_results_clamps_empty_page_and_discards_run() {
    if find_edge().is_none() {
        eprintln!("SKIPPED: Microsoft Edge (msedge.exe) is not installed on this host.");
        return;
    }

    let (base_url, server) = start_test_site().await;
    let temp = tempdir().expect("tempdir");
    let profile_dir = temp.path().join("edge-profile");
    let cancel = CancellationToken::new();
    let session_id = SessionId::from("search-int-1");

    let manager = BrowserManager::new(LaunchOptions::headless(profile_dir));

    // Real extraction against DDG-style result markup from the local test site.
    manager
        .open_url(&session_id, &format!("{base_url}/search-results"), &cancel)
        .await
        .expect("open search results page");
    let items = manager
        .extract_search_results(&session_id, 20, &cancel)
        .await
        .expect("extract search results");
    assert_eq!(items.len(), 3, "items: {items:?}");
    assert_eq!(items[0].title, "Alpha Title");
    assert_eq!(items[0].url, "https://example.org/alpha");
    assert_eq!(items[0].snippet, "Alpha snippet text.");
    assert_eq!(items[1].title, "Beta Title");
    assert_eq!(items[1].url, "https://example.org/beta");
    assert_eq!(items[1].snippet, "Beta snippet text.");
    assert_eq!(items[2].title, "Gamma Title");
    assert_eq!(items[2].url, "https://example.org/gamma");
    assert_eq!(items[2].snippet, "Gamma snippet text.");

    // max_results clamp: below the page count, above it, and zero (clamped to 1).
    let two = manager
        .extract_search_results(&session_id, 2, &cancel)
        .await
        .expect("extract clamped to 2");
    assert_eq!(two.len(), 2);
    assert_eq!(two[1].title, "Beta Title");
    let many = manager
        .extract_search_results(&session_id, 100, &cancel)
        .await
        .expect("extract clamped to page count");
    assert_eq!(many.len(), 3);
    let one = manager
        .extract_search_results(&session_id, 0, &cancel)
        .await
        .expect("extract clamped to 1");
    assert_eq!(one.len(), 1);
    assert_eq!(one[0].title, "Alpha Title");

    // Empty page: no result markup extracts to an empty list.
    manager
        .open_url(&session_id, &format!("{base_url}/search-empty"), &cancel)
        .await
        .expect("open empty page");
    let none = manager
        .extract_search_results(&session_id, 20, &cancel)
        .await
        .expect("extract from empty page");
    assert!(none.is_empty(), "items: {none:?}");

    // Ephemeral-run cleanup (defect 4): after stop + discard the synthetic
    // session's run is gone from status.
    assert!(
        manager
            .status()
            .await
            .runs
            .iter()
            .any(|run| run.session_id == session_id),
        "run must be listed before discard"
    );
    manager.stop_session(&session_id).await;
    manager.discard_session(&session_id).await;
    let status = manager.status().await;
    assert!(
        !status.runs.iter().any(|run| run.session_id == session_id),
        "discarded run must not appear in status: {:?}",
        status.runs
    );

    manager.shutdown().await;
    server.abort();
}
