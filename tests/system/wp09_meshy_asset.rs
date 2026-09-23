//! WP09 — Meshy API v2 & asset management gate matrix (AC19).
//!
//! 1. `test_ac19_submit_timeout_preserves_external_id_and_never_duplicates_paid_task`
//!    — a submit timeout sets `NeedsAttention` after exactly one create; a
//!    persisted `task_id` is resumed across a simulated host restart without a
//!    second billable create;
//! 2. `test_meshy_task_lifecycle_create_poll_download_verify` — create ->
//!    `IN_PROGRESS` -> `SUCCEEDED` -> download GLB + texture, verify SHA-256 and
//!    the generated `AssetManifest`;
//! 3. `test_expired_url_refreshes_from_task_status_without_re_rendering` — an
//!    expired CDN URL is refreshed from task status, never by a new render;
//! 4. `test_asset_cache_reuse_and_distinct_meshy_budget` — a cached brief costs
//!    0 credits and an over-budget submit is refused;
//! 5. `test_http_error_mappings_401_402_429_produce_explicit_states` — 401/402/
//!    429 map to typed states and never loop.
//!
//! All scenarios use deterministic fixtures: 100% pass with no Meshy credit or
//! network. Live acceptance with a real key remains `BLOCKED_EXTERNAL`.

use std::rc::Rc;

use wind_integration_meshy::{
    sha256_hex, AssetBrief, AssetFileRole, FetchOutcome, FileTaskStore, FixtureFetcher,
    FixtureTransport, MemoryTaskStore, MeshyApiKey, MeshyBudget, MeshyError, MeshyOrchestrator,
    MeshyTaskState, RemoteTaskState, RunOutcome, SubmitOutcome, SubmitReceipt, TaskStatus,
};

fn brief() -> AssetBrief {
    AssetBrief::new("a friendly robot mascot", "realistic", "triangle")
}

fn succeeded(task_id: &str, model: &str, texture: &str, credits: u32) -> TaskStatus {
    TaskStatus {
        task_id: task_id.to_string(),
        state: RemoteTaskState::Succeeded,
        progress: 100,
        model_urls: vec![model.to_string()],
        texture_urls: vec![texture.to_string()],
        thumbnail_url: None,
        credits_charged: Some(credits),
        model_version: "meshy-4".to_string(),
        api_version: "v2".to_string(),
        failure_reason: None,
    }
}

fn bytes(payload: &[u8]) -> FetchOutcome {
    FetchOutcome::Bytes(payload.to_vec())
}

#[test]
fn test_ac19_submit_timeout_preserves_external_id_and_never_duplicates_paid_task() {
    // --- Part A: submit timeout before a task id must never be retried -------
    let transport = Rc::new(FixtureTransport::new());
    transport.push_submit(Err(MeshyError::SubmitOutcomeUnknown));
    let fetcher = Rc::new(FixtureFetcher::new());
    let dir = tempfile::tempdir().unwrap();
    let store = Rc::new(FileTaskStore::open(dir.path().join("tasks.json")).unwrap());
    let mut orchestrator = MeshyOrchestrator::new(
        transport.clone(),
        fetcher,
        store,
        dir.path().join("assets"),
        MeshyBudget::new(100),
    );

    let outcome = orchestrator.run(&brief()).unwrap();
    assert!(matches!(outcome, RunOutcome::NeedsAttention { .. }));
    assert_eq!(
        transport.submit_calls(),
        1,
        "an unknown submit outcome must not be retried"
    );
    assert_eq!(transport.poll_calls(), 0, "no task id -> nothing to poll");
    let record = orchestrator.task_record(&brief()).unwrap().unwrap();
    assert_eq!(record.state, MeshyTaskState::NeedsAttention);
    assert!(record.external_task_id.is_none());
    assert_eq!(orchestrator.budget().spent_credits(), 0);

    // --- Part B: an accepted submit persists the id; restart resumes it ------
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tasks.json");

    {
        let transport = Rc::new(FixtureTransport::new());
        transport.push_submit(Ok(SubmitReceipt {
            task_id: "task_paid_1".to_string(),
        }));
        let store = Rc::new(FileTaskStore::open(&path).unwrap());
        let mut session = MeshyOrchestrator::new(
            transport.clone(),
            Rc::new(FixtureFetcher::new()),
            store,
            dir.path().join("assets"),
            MeshyBudget::new(100),
        );
        let outcome = session.submit(&brief()).unwrap();
        assert!(matches!(outcome, SubmitOutcome::Submitted { .. }));
        assert_eq!(transport.submit_calls(), 1);
    }

    // Simulated host restart: a fresh transport with no create script.
    let transport = Rc::new(FixtureTransport::new());
    transport.push_poll(Ok(succeeded(
        "task_paid_1",
        "https://cdn/model.glb",
        "https://cdn/texture.png",
        20,
    )));
    let fetcher = Rc::new(FixtureFetcher::new());
    fetcher.script("https://cdn/model.glb", bytes(b"glb"));
    fetcher.script("https://cdn/texture.png", bytes(b"tex"));
    let store = Rc::new(FileTaskStore::open(&path).unwrap());
    let mut restarted = MeshyOrchestrator::new(
        transport.clone(),
        fetcher,
        store,
        dir.path().join("assets"),
        MeshyBudget::new(100),
    );

    let outcome = restarted.resume(&brief()).unwrap();
    assert!(matches!(outcome, RunOutcome::Completed(_)));
    assert_eq!(
        transport.submit_calls(),
        0,
        "resume must never create a second paid task"
    );
    assert_eq!(transport.polled_ids(), vec!["task_paid_1".to_string()]);
}

#[test]
fn test_meshy_task_lifecycle_create_poll_download_verify() {
    let transport = Rc::new(FixtureTransport::new());
    transport.push_submit(Ok(SubmitReceipt {
        task_id: "task_life".to_string(),
    }));
    transport.push_poll(Ok(TaskStatus::in_progress("task_life", 42)));
    transport.push_poll(Ok(succeeded(
        "task_life",
        "https://cdn/life.glb",
        "https://cdn/life_tex.png",
        20,
    )));

    let model_bytes = b"GLB-BYTES".to_vec();
    let texture_bytes = b"TEXTURE-BYTES".to_vec();
    let fetcher = Rc::new(FixtureFetcher::new());
    fetcher.script("https://cdn/life.glb", bytes(&model_bytes));
    fetcher.script("https://cdn/life_tex.png", bytes(&texture_bytes));

    let dir = tempfile::tempdir().unwrap();
    let assets_root = dir.path().join("assets");
    let store = Rc::new(MemoryTaskStore::new());
    let mut orchestrator = MeshyOrchestrator::new(
        transport.clone(),
        fetcher,
        store,
        &assets_root,
        MeshyBudget::new(100),
    );

    let outcome = orchestrator.run(&brief()).unwrap();
    let manifest = match outcome {
        RunOutcome::Completed(manifest) => manifest,
        other => panic!("expected Completed, got {other:?}"),
    };

    assert_eq!(manifest.provider, "meshy");
    assert_eq!(manifest.external_task_id, "task_life");
    assert_eq!(manifest.model_version, "meshy-4");
    assert_eq!(manifest.api_version, "v2");
    assert_eq!(manifest.credits_spent, 20);
    assert_eq!(manifest.files.len(), 2);
    assert_eq!(
        manifest.files[0].role,
        AssetFileRole::Model,
        "model output is materialized first"
    );
    assert_eq!(manifest.files[0].sha256, sha256_hex(&model_bytes));
    assert_eq!(manifest.files[1].sha256, sha256_hex(&texture_bytes));
    assert_eq!(
        manifest.total_bytes,
        (model_bytes.len() + texture_bytes.len()) as u64
    );
    assert_eq!(manifest.revisions.len(), 1);
    assert!(manifest.rights.evidence.contains("task_life"));

    // Every file is on disk and re-hashes to the recorded sha256.
    manifest.verify_files(&assets_root).unwrap();
    let model_file = manifest
        .files
        .iter()
        .find(|file| file.role == AssetFileRole::Model)
        .unwrap();
    assert!(assets_root.join(&model_file.relative_path).is_file());

    // The manifest carries no credential material.
    let json = serde_json::to_string(&manifest).unwrap();
    assert!(!json.contains("MESHY_API_KEY"));
    assert_eq!(
        orchestrator.task_record(&brief()).unwrap().unwrap().state,
        MeshyTaskState::Succeeded
    );
}

#[test]
fn test_expired_url_refreshes_from_task_status_without_re_rendering() {
    let transport = Rc::new(FixtureTransport::new());
    transport.push_submit(Ok(SubmitReceipt {
        task_id: "task_exp".to_string(),
    }));
    transport.push_poll(Ok(succeeded(
        "task_exp",
        "https://cdn/expired.glb",
        "https://cdn/texture.png",
        20,
    )));
    // The refresh poll returns a fresh signed URL for the model.
    transport.push_poll(Ok(succeeded(
        "task_exp",
        "https://cdn/fresh.glb",
        "https://cdn/texture.png",
        20,
    )));

    let fetcher = Rc::new(FixtureFetcher::new());
    fetcher.script("https://cdn/expired.glb", FetchOutcome::Expired(403));
    fetcher.script("https://cdn/fresh.glb", bytes(b"FRESH-MODEL"));
    fetcher.script("https://cdn/texture.png", bytes(b"TEX"));

    let dir = tempfile::tempdir().unwrap();
    let mut orchestrator = MeshyOrchestrator::new(
        transport.clone(),
        fetcher.clone(),
        Rc::new(MemoryTaskStore::new()),
        dir.path().join("assets"),
        MeshyBudget::new(100),
    );

    let outcome = orchestrator.run(&brief()).unwrap();
    let manifest = match outcome {
        RunOutcome::Completed(manifest) => manifest,
        other => panic!("expected Completed after refresh, got {other:?}"),
    };

    let model_file = manifest
        .files
        .iter()
        .find(|file| file.role == AssetFileRole::Model)
        .unwrap();
    assert_eq!(model_file.sha256, sha256_hex(b"FRESH-MODEL"));
    assert_eq!(fetcher.call_count("https://cdn/expired.glb"), 1);
    assert_eq!(fetcher.call_count("https://cdn/fresh.glb"), 1);
    assert_eq!(
        transport.submit_calls(),
        1,
        "refreshing an expired URL must never re-render the asset"
    );
    assert_eq!(
        transport.poll_calls(),
        2,
        "one status poll + one URL refresh"
    );
}

#[test]
fn test_asset_cache_reuse_and_distinct_meshy_budget() {
    let transport = Rc::new(FixtureTransport::new());
    transport.push_submit(Ok(SubmitReceipt {
        task_id: "task_cache".to_string(),
    }));
    transport.push_poll(Ok(succeeded(
        "task_cache",
        "https://cdn/cache.glb",
        "https://cdn/cache_tex.png",
        20,
    )));
    let fetcher = Rc::new(FixtureFetcher::new());
    fetcher.script("https://cdn/cache.glb", bytes(b"glb"));
    fetcher.script("https://cdn/cache_tex.png", bytes(b"tex"));

    let dir = tempfile::tempdir().unwrap();
    let mut orchestrator = MeshyOrchestrator::new(
        transport.clone(),
        fetcher.clone(),
        Rc::new(MemoryTaskStore::new()),
        dir.path().join("assets"),
        MeshyBudget::new(1000),
    );

    let first = orchestrator.run(&brief()).unwrap();
    let asset_id = match &first {
        RunOutcome::Completed(manifest) => manifest.asset_id.clone(),
        other => panic!("expected Completed, got {other:?}"),
    };
    let spent_after_first = orchestrator.budget().spent_credits();
    assert_eq!(spent_after_first, 20);

    let second = orchestrator.run(&brief()).unwrap();
    assert!(
        matches!(second, RunOutcome::Reused(_)),
        "the same brief must reuse the cached asset"
    );
    assert_eq!(
        orchestrator.budget().spent_credits(),
        spent_after_first,
        "a cache hit costs zero credits"
    );
    assert_eq!(transport.submit_calls(), 1, "no second provider create");
    assert!(orchestrator.cache().by_asset_id(&asset_id).is_some());

    // A distinct, separate budget refuses an over-ceiling submit.
    let tight_transport = Rc::new(FixtureTransport::new());
    let tight_dir = tempfile::tempdir().unwrap();
    let mut tight = MeshyOrchestrator::new(
        tight_transport.clone(),
        fetcher,
        Rc::new(MemoryTaskStore::new()),
        tight_dir.path().join("assets"),
        MeshyBudget::new(5),
    );
    let error = tight
        .submit(&AssetBrief::new("another brief", "realistic", "triangle"))
        .unwrap_err();
    assert!(matches!(
        error,
        MeshyError::BudgetExceeded {
            limit: 5,
            requested: 20,
            ..
        }
    ));
    assert_eq!(
        tight_transport.submit_calls(),
        0,
        "an over-budget brief never reaches the provider"
    );
}

#[test]
fn test_http_error_mappings_401_402_429_produce_explicit_states() {
    let cases = [
        (MeshyError::Unauthorized, "HTTP_401_UNAUTHORIZED"),
        (
            MeshyError::InsufficientCredits,
            "HTTP_402_INSUFFICIENT_CREDITS",
        ),
        (
            MeshyError::RateLimited {
                retry_after_secs: Some(30),
            },
            "HTTP_429_RATE_LIMITED",
        ),
    ];

    for (error, expected_code) in cases {
        let transport = Rc::new(FixtureTransport::new());
        transport.push_submit(Err(error.clone()));
        let dir = tempfile::tempdir().unwrap();
        let mut orchestrator = MeshyOrchestrator::new(
            transport.clone(),
            Rc::new(FixtureFetcher::new()),
            Rc::new(MemoryTaskStore::new()),
            dir.path().join("assets"),
            MeshyBudget::new(100),
        );

        let returned = orchestrator.run(&brief()).unwrap_err();
        assert_eq!(returned.code(), expected_code);
        assert_eq!(returned, error);
        assert_eq!(
            transport.submit_calls(),
            1,
            "{expected_code} must not loop on retry"
        );
        assert_eq!(transport.poll_calls(), 0);
        assert_eq!(
            returned.is_retryable(),
            matches!(error, MeshyError::RateLimited { .. })
        );
        assert_eq!(
            orchestrator.task_record(&brief()).unwrap().unwrap().state,
            MeshyTaskState::Failed
        );
    }

    // The API key can never leak through its own Debug.
    let key = MeshyApiKey::new("msy_live_super_secret");
    assert!(!format!("{key:?}").contains("super_secret"));
}
