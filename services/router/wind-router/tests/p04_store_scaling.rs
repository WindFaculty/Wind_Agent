//! Phase 4 store scaling — `services/router/REMEDIATION_PLAN.md` §5 items
//! H1, H2, H6 and H9.
//!
//! * **H1** `count_non_terminal()` filters `state NOT IN (...)` on every submit
//!   (inside the bounded-insert transaction) and on every `/metrics` scrape. The
//!   test proves the `state` index is really picked up by the planner, and that
//!   a database file created *before* the index existed gains it on open.
//! * **H6** the startup recovery sweep pages one state at a time
//!   (`list_by_state_page`). Two tests cover the store side: the page walk is
//!   served by `(state, request_id)` in index order rather than sorted per page,
//!   and an index the schema batch cannot reshape is migrated on open. The sweep
//!   side (a request past a page boundary is still swept, and is listed once) is
//!   in `router_recovery_batching.rs`.
//! * **H2** `prune_terminal()` used to run three deletes per request inside one
//!   write transaction (150.000 statements at the default retention bound). The
//!   test seeds more prunable requests than fit in a single batch and asserts
//!   that every one of them is gone, with no orphaned child rows.
//! * **H9** a request parked in `WaitingRetry` must stay re-drivable: the store
//!   must never strand it, and `activate_ready() == false` must not be
//!   mistaken for "terminal". See `activate_ready` in `persistence.rs` and the
//!   two end-to-end reproductions at the bottom of this file — the pool-wait
//!   park and the retry-backoff park.

#![allow(clippy::result_large_err)]

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use wind_kernel::{IdSource, SessionId, TurnId};
use wind_model::application::{
    GatewayConfig, GatewayConsumer, GatewayError, GatewayLimits, GatewayOutcome,
    ModelGatewayService, ProviderInstanceConfig, RetryPolicy,
};
use wind_model::catalog::{ProviderProtocol, StaticModelCatalog};
use wind_model::domain::{
    CancelToken, ChatMessage, ChatRole, ContentBlock, CredentialError, CredentialMaterial,
    CredentialReference, GenerationOptions, ModelRequest, ModelStreamEvent, ProviderError,
    ProviderErrorKind, ProviderInstanceId, RequestTimeouts, Timestamp,
};
use wind_model::ports::CredentialResolver;
use wind_model::routing::{ModelAccessPolicy, ReliabilityPolicy};
use wind_router::persistence::{
    NewRequest, RequestStore, ATTEMPT_FAILED, LIST_BY_STATE_PAGE_SQL, PRUNE_BATCH_IDS,
};
use wind_router::protocol::TERMINAL_STATES_SQL;
use wind_router::{
    CreateRequest, CredentialConfig, CredentialPool, DispatchPolicy, RequestBudget, RequestState,
    RouterBackend, RouterIdSource, RouterService,
};

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

const STATE_INDEX: &str = "idx_router_requests_state";

/// The exact predicate behind `RequestStore::count_non_terminal()`.
fn count_non_terminal_sql() -> String {
    format!("SELECT COUNT(*) FROM router_requests WHERE state NOT IN {TERMINAL_STATES_SQL}")
}

fn plan_of(conn: &rusqlite::Connection, sql: &str) -> Vec<String> {
    let mut stmt = conn
        .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
        .expect("prepare EXPLAIN QUERY PLAN");
    let rows = stmt
        .query_map([], |row| row.get::<_, String>(3))
        .expect("run EXPLAIN QUERY PLAN");
    rows.map(|row| row.expect("plan row")).collect()
}

/// `plan_of` for a statement that takes bind parameters: `EXPLAIN QUERY PLAN`
/// validates the parameter count, so the cursor and the limit have to be bound
/// even though nothing runs.
fn plan_of_page(conn: &rusqlite::Connection, cursor: Option<&str>) -> Vec<String> {
    let mut stmt = conn
        .prepare(&format!("EXPLAIN QUERY PLAN {LIST_BY_STATE_PAGE_SQL}"))
        .expect("prepare EXPLAIN QUERY PLAN");
    let rows = stmt
        .query_map(rusqlite::params!["Queued", cursor, 64i64], |row| {
            row.get::<_, String>(3)
        })
        .expect("run EXPLAIN QUERY PLAN");
    rows.map(|row| row.expect("plan row")).collect()
}

/// A plan row that walks the whole table with no index to help it.
fn is_bare_table_scan(detail: &str) -> bool {
    let detail = detail.trim();
    (detail.starts_with("SCAN router_requests") || detail.starts_with("SCAN TABLE router_requests"))
        && !detail.contains("INDEX")
}

/// Whole-second base for seeded rows. Every row in this file is seeded on a
/// whole second so a test never depends on where the fraction lands; the store
/// orders on `schema::ts_order_key`, so a fraction is no longer a hazard, and
/// `retention_keeps_the_chronologically_newest_across_a_fraction_boundary`
/// covers that directly.
fn base_ts() -> Timestamp {
    Timestamp::from_unix_seconds(1_800_000_000).expect("base")
}

fn seed_request(
    store: &RequestStore,
    request_id: &str,
    idempotency_key: &str,
    created_at: Timestamp,
    deadline: Timestamp,
) {
    let new = NewRequest {
        request_id,
        idempotency_key,
        payload_hash: "hash",
        payload_json: "{}",
        created_at,
        deadline,
        generation: 1,
    };
    assert!(
        store.insert_request_bounded(&new, None).expect("insert"),
        "request {request_id} must be inserted"
    );
}

/// Insert a request and drive it all the way to terminal, leaving one attempt
/// row and one event row behind so prune has children to delete.
fn seed_terminal(
    store: &RequestStore,
    request_id: &str,
    created_at: Timestamp,
    updated_at: Timestamp,
) {
    let deadline = created_at.plus_seconds(3_600).expect("deadline");
    seed_request(store, request_id, request_id, created_at, deadline);
    assert!(
        store
            .begin_run(
                request_id,
                1,
                "scripted",
                "scripted/main",
                "router-managed",
                created_at
            )
            .expect("begin run")
            .is_some(),
        "attempt row for {request_id}"
    );
    store
        .append_event(
            request_id,
            1,
            &ModelStreamEvent::Started {
                request_id: request_id.to_string(),
                provider: "scripted".to_string(),
                model_id: "scripted/main".to_string(),
                attempt: 1,
                at: created_at,
            },
            created_at,
        )
        .expect("append event");
    assert!(
        store
            .finalize_failure(
                request_id,
                1,
                RequestState::Failed,
                Some("{\"kind\":\"Upstream\"}"),
                "[]",
                ATTEMPT_FAILED,
                false,
                None,
                updated_at,
            )
            .expect("finalize"),
        "request {request_id} must reach a terminal state"
    );
}

fn table_count(conn: &rusqlite::Connection, table: &str) -> i64 {
    conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
        row.get(0)
    })
    .expect("count rows")
}

// ---------------------------------------------------------------------------
// P3.1 — retention / storage overhead, measured rather than asserted in prose
// ---------------------------------------------------------------------------

/// Bytes on disk for a terminal request's durable footprint.
///
/// SQLite never returns freed pages to the filesystem without a `VACUUM`, so
/// this reads `PRAGMA page_count * page_size` (plus the WAL) rather than the
/// file size alone — otherwise a store that grew and shrank would report its
/// high-water mark forever and the retention number would be a lie.
fn db_bytes(db: &std::path::Path) -> u64 {
    let conn = rusqlite::Connection::open(db).expect("open for measurement");
    let page_count: i64 = conn
        .query_row("PRAGMA page_count", [], |row| row.get(0))
        .expect("page_count");
    let page_size: i64 = conn
        .query_row("PRAGMA page_size", [], |row| row.get(0))
        .expect("page_size");
    let mut bytes = (page_count * page_size) as u64;
    // The WAL holds committed pages not yet checkpointed; ignoring it would
    // report a store as smaller than it is at the moment of the read.
    for suffix in ["-wal", "-shm"] {
        let path = db.with_extension(format!("db{suffix}"));
        if let Ok(meta) = std::fs::metadata(&path) {
            bytes += meta.len();
        }
    }
    bytes
}

/// P3.1 METRIC, third clause: how much durable space a terminal request with
/// one attempt costs, and what `prune_terminal` hands back.
///
/// The number is *printed* and only bounded loosely, on purpose. A byte-exact
/// assertion would break on every SQLite version bump and every payload change
/// while proving nothing about correctness; what must hold is the shape — that
/// the cost is on the order of hundreds of bytes rather than kilobytes, and
/// that pruning genuinely reclaims. The printed figure is the actual
/// measurement, reproducible by running this test with `--nocapture`.
#[test]
fn retention_reclaims_the_durable_footprint_of_a_terminal_request() {
    const REQUESTS: u32 = 200;

    let dir = tempfile::tempdir().expect("temp dir");
    let db = dir.path().join("router.db");
    let store = RequestStore::open(&db).expect("open store");
    let base = base_ts();

    // Empty store after a WAL checkpoint: the baseline the delta is measured
    // against, so the schema's own page cost is not billed to the requests.
    {
        let conn = rusqlite::Connection::open(&db).expect("checkpoint");
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
            .expect("checkpoint");
    }
    let baseline = db_bytes(&db);

    for index in 0..REQUESTS {
        let id = format!("mreq_bytes_{index:05}");
        let at = base.plus_millis(i64::from(index)).expect("stamp");
        seed_terminal(&store, &id, at, at);
    }

    let conn = rusqlite::Connection::open(&db).expect("raw connection");
    assert_eq!(table_count(&conn, "router_requests"), i64::from(REQUESTS));
    assert_eq!(table_count(&conn, "router_attempts"), i64::from(REQUESTS));
    assert_eq!(table_count(&conn, "router_events"), i64::from(REQUESTS));
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
        .expect("checkpoint");
    drop(conn);

    let filled = db_bytes(&db);
    let per_request = (filled - baseline) / u64::from(REQUESTS);

    // Loose upper bound, not a byte-exact pin: this catches a schema that has
    // started storing something unbounded per attempt (a whole transcript, a
    // response body) without breaking on a SQLite page-size change.
    assert!(
        per_request < 4_096,
        "a terminal request costs {per_request} B/request; per-attempt durable \
         storage has grown past the 4 KiB this bound was written against"
    );

    // Retention must actually reclaim. Everything seeded here is terminal, so
    // keeping the newest 10 deletes 190 of them; a prune that deleted nothing
    // would still satisfy a size assertion above, which is why this is separate.
    let deleted = store.prune_terminal(None, Some(10)).expect("prune");
    assert_eq!(deleted, u64::from(REQUESTS - 10));

    let conn = rusqlite::Connection::open(&db).expect("raw connection");
    assert_eq!(table_count(&conn, "router_requests"), 10);
    assert_eq!(table_count(&conn, "router_attempts"), 10);
    assert_eq!(table_count(&conn, "router_events"), 10);
    conn.execute_batch("VACUUM").expect("vacuum");
    // `VACUUM` rewrites the whole database through the WAL, so a checkpoint is
    // required before reading the size: without it the WAL still holds a full
    // copy and `db_bytes` counts every page twice, making a prune that freed
    // 95% of the store look like it grew.
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
        .expect("checkpoint after vacuum");
    drop(conn);

    let pruned = db_bytes(&db);
    assert!(
        pruned < filled,
        "pruning 190 of {REQUESTS} terminal requests must return space \
         (filled {filled} B -> pruned {pruned} B)"
    );
    println!(
        "P3.1 storage: baseline {baseline} B, {REQUESTS} terminal requests \
         {filled} B, {per_request} B/request (request+attempt+event rows), \
         after keeping 10: {pruned} B"
    );
}

fn has_index(conn: &rusqlite::Connection, name: &str) -> bool {
    conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = ?1",
        [name],
        |row| row.get::<_, i64>(0),
    )
    .expect("query sqlite_master")
        > 0
}

/// The columns an index actually has, in index order. An absent index reports
/// none, which is how the store's own migration check tells "missing" from
/// "the wrong shape".
fn index_columns(conn: &rusqlite::Connection, name: &str) -> Vec<String> {
    let mut stmt = conn
        .prepare(&format!("PRAGMA index_info({name})"))
        .expect("prepare index_info");
    let rows = stmt
        .query_map([], |row| row.get::<_, String>(2))
        .expect("run index_info");
    rows.map(|row| row.expect("column name")).collect()
}

// ---------------------------------------------------------------------------
// H1 — the non-terminal count is index-backed
// ---------------------------------------------------------------------------

/// The non-terminal count must not degrade into a bare table scan, and a
/// database that predates the index must gain it on open.
///
/// The plan *wording* is SQLite-version dependent (older builds say
/// `SEARCH`, newer ones `SCAN ... USING COVERING INDEX`), so the assertions pin
/// the two things that are stable: the plan references the index, and no plan
/// row is a bare `router_requests` scan with no index behind it.
#[test]
fn non_terminal_count_is_served_by_the_state_index() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    // Opening the store runs the whole schema batch, so the index exists.
    let store = RequestStore::open(&db).expect("open store");
    let base = base_ts();
    for index in 0..400 {
        let id = format!("mreq_h1_{index:04}");
        let at = base.plus_seconds(index).unwrap();
        if index % 2 == 0 {
            seed_terminal(&store, &id, at, at);
        } else {
            seed_request(&store, &id, &id, at, at.plus_seconds(60).unwrap());
        }
    }
    assert_eq!(store.count_non_terminal().expect("count"), 200);

    let sql = count_non_terminal_sql();
    let conn = rusqlite::Connection::open(&db).expect("raw connection");
    assert!(has_index(&conn, STATE_INDEX), "the state index must exist");

    let indexed = plan_of(&conn, &sql);
    println!("[h1] plan with {STATE_INDEX}: {indexed:?}");

    // Drop the index to observe what the plan looked like before the fix.
    conn.execute(&format!("DROP INDEX {STATE_INDEX}"), [])
        .expect("drop index");
    let bare = plan_of(&conn, &sql);
    println!("[h1] plan without the index: {bare:?}");

    conn.execute(
        &format!("CREATE INDEX IF NOT EXISTS {STATE_INDEX} ON router_requests(state)"),
        [],
    )
    .expect("restore index");

    assert!(
        indexed.iter().any(|detail| detail.contains(STATE_INDEX)),
        "the non-terminal count must be served by {STATE_INDEX}, got {indexed:?}"
    );
    assert!(
        !indexed.iter().any(|detail| is_bare_table_scan(detail)),
        "the non-terminal count must not fall back to a bare table scan, got {indexed:?}"
    );
    assert!(
        bare.iter().any(|detail| is_bare_table_scan(detail)),
        "without the index the plan is expected to scan the table, got {bare:?} \
         (if SQLite changed its wording, update `is_bare_table_scan`)"
    );
}

/// A database file created before the index existed must pick it up on open.
///
/// Every statement in the schema batch is `IF NOT EXISTS` and the batch is
/// re-run on every open (`RequestStore::from_connection`), so there is no
/// `user_version` gate to bump — reopening is the whole migration.
#[test]
fn an_existing_database_gains_the_state_index_on_open() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    // An "old" file: the store exists, the index does not.
    let store = RequestStore::open(&db).expect("open store");
    let base = base_ts();
    seed_request(
        &store,
        "mreq_legacy",
        "idem-legacy",
        base,
        base.plus_seconds(60).unwrap(),
    );
    let conn = rusqlite::Connection::open(&db).expect("raw connection");
    conn.execute(&format!("DROP INDEX {STATE_INDEX}"), [])
        .expect("simulate a pre-H1 file");
    assert!(!has_index(&conn, STATE_INDEX));
    drop(conn);
    drop(store);

    // Reopen: the schema batch runs again and restores it.
    let reopened = RequestStore::open(&db).expect("reopen store");
    assert_eq!(reopened.count_non_terminal().expect("count"), 1);
    let conn = rusqlite::Connection::open(&db).expect("raw connection");
    assert!(
        has_index(&conn, STATE_INDEX),
        "reopening an existing database must add the missing index"
    );
}

// ---------------------------------------------------------------------------
// H6 — the recovery page walk, and the index that serves it
// ---------------------------------------------------------------------------

/// The recovery sweep pages one state at a time ordered by `request_id`
/// (`LIST_BY_STATE_PAGE_SQL`). With `(state, request_id)` that order *is* the
/// index order, so a page is an index seek; with the single-column index H1
/// shipped, every page is additionally sorted through a temp b-tree.
#[test]
fn the_paged_state_walk_is_served_by_the_composite_index() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");
    let store = RequestStore::open(&db).expect("open store");
    let base = base_ts();
    for index in 0..400 {
        let id = format!("mreq_h6_{index:04}");
        seed_request(&store, &id, &id, base, base.plus_seconds(600).unwrap());
    }

    let conn = rusqlite::Connection::open(&db).expect("raw connection");
    let plan = plan_of_page(&conn, None);
    let resumed = plan_of_page(&conn, Some("mreq_h6_0100"));
    println!("[h6] plan with {STATE_INDEX}(state, request_id): {plan:?}");
    for rows in [&plan, &resumed] {
        assert!(
            rows.iter().any(|detail| detail.contains(STATE_INDEX)),
            "the recovery page walk must be served by {STATE_INDEX}, got {rows:?}"
        );
        assert!(
            !rows.iter().any(|detail| detail.contains("TEMP B-TREE")),
            "the page walk must take its order from the index instead of sorting \
             every page, got {rows:?}"
        );
    }

    // Control: the index shape the H1 fix shipped. Same seek, plus a sort.
    conn.execute(&format!("DROP INDEX {STATE_INDEX}"), [])
        .expect("drop index");
    conn.execute(
        &format!("CREATE INDEX {STATE_INDEX} ON router_requests(state)"),
        [],
    )
    .expect("create single-column index");
    let single = plan_of_page(&conn, None);
    println!("[h6] plan with {STATE_INDEX}(state): {single:?}");
    assert!(
        single.iter().any(|detail| detail.contains("TEMP B-TREE")),
        "the single-column index is the whole reason for the composite one, got \
         {single:?} (if SQLite changed its wording, drop this control)"
    );
}

/// `CREATE INDEX IF NOT EXISTS` matches on the index *name*, so the schema batch
/// cannot change the columns of an index a previous build already created: a
/// database from before H6 would keep `(state)` forever and silently sort every
/// recovery page. Reopening is the store's only migration hook, so it has to do
/// the drop/recreate itself.
#[test]
fn a_pre_composite_database_gains_the_composite_state_index_on_open() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");
    let store = RequestStore::open(&db).expect("open store");
    let base = base_ts();
    for index in 0..3 {
        let id = format!("mreq_legacy_h6_{index}");
        seed_request(&store, &id, &id, base, base.plus_seconds(600).unwrap());
    }

    // A file left by an earlier build: same index name, single column.
    let conn = rusqlite::Connection::open(&db).expect("raw connection");
    conn.execute(&format!("DROP INDEX {STATE_INDEX}"), [])
        .expect("drop index");
    conn.execute(
        &format!("CREATE INDEX {STATE_INDEX} ON router_requests(state)"),
        [],
    )
    .expect("create legacy index");
    assert_eq!(index_columns(&conn, STATE_INDEX), vec!["state"]);
    drop(conn);
    drop(store);

    let reopened = RequestStore::open(&db).expect("reopen store");
    assert_eq!(reopened.count_non_terminal().expect("count"), 3);
    let conn = rusqlite::Connection::open(&db).expect("raw connection");
    assert_eq!(
        index_columns(&conn, STATE_INDEX),
        vec!["state", "request_id"],
        "reopening must migrate an index the schema batch cannot reshape"
    );
}

/// The paging contract of `list_by_state_page` itself: ordered, and every row
/// of the state visited exactly once however many pages it takes. Driven with a
/// deliberately small limit, because `RequestRegistry::recover()`'s own limit is
/// not observable from here.
#[test]
fn the_state_page_walk_visits_every_row_once() {
    const LIMIT: usize = 64;
    const TOTAL: usize = LIMIT * 3 + 5;

    let store = RequestStore::open_in_memory().expect("open store");
    let base = base_ts();
    let deadline = base.plus_seconds(600).unwrap();
    for index in 0..TOTAL {
        let id = format!("mreq_page_{index:04}");
        seed_request(&store, &id, &id, base, deadline);
    }
    // Another state must never leak into the page.
    seed_request(&store, "mreq_page_other", "idem-other", base, deadline);
    assert!(store
        .wait_for_quota(
            "mreq_page_other",
            1,
            base.plus_seconds(30).unwrap(),
            "{}",
            base
        )
        .expect("park"));

    let mut walked: Vec<String> = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let page = store
            .list_by_state_page(RequestState::Queued, cursor.as_deref(), LIMIT)
            .expect("page");
        for row in &page {
            assert_eq!(row.deadline_utc, deadline, "deadline must survive mapping");
            assert_eq!(row.next_eligible_at_utc, None);
            assert!(!row.committed);
            assert!(row.request_id > cursor.clone().unwrap_or_default());
            walked.push(row.request_id.clone());
        }
        let Some(last) = page.last().map(|row| row.request_id.clone()) else {
            break;
        };
        cursor = Some(last);
        if page.len() < LIMIT {
            break;
        }
    }

    assert_eq!(
        walked.len(),
        TOTAL,
        "no row may be skipped or visited twice"
    );
    let mut sorted = walked.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted.len(), TOTAL, "a row was visited twice");
    assert_eq!(walked, sorted, "pages must come back in request_id order");
    assert!(!walked.contains(&"mreq_page_other".to_string()));
}

// ---------------------------------------------------------------------------
// Retention ordering — a variable-width timestamp column must still order
// chronologically
// ---------------------------------------------------------------------------

/// The retention prune must keep the chronologically newest terminal requests
/// even when every row lands inside the same second.
///
/// `to_rfc3339_utc` trims trailing zeros off the fraction, so the three rows
/// below are stored as `...T00:00:00Z`, `...T00:00:00.5Z` and
/// `...T00:00:00.504Z`. As TEXT those sort in *exactly the reverse* order
/// (`'.'` 0x2E and `'0'` 0x30 both sort below `'Z'` 0x5A), so ordering the raw
/// column keeps `req_at_000` — 500 ms older than `req_at_504` — as the newest
/// and prunes the actual newest one instead.
///
/// Rows go in through `insert_request_bounded` / `begin_run` /
/// `finalize_failure`, the real write path, and the fractions come from
/// `plus_millis` rather than hand-written SQL, so the stored text is whatever
/// the current serializer produces.
#[test]
fn retention_keeps_the_chronologically_newest_across_a_fraction_boundary() {
    let dir = tempfile::tempdir().unwrap();
    let base = base_ts();
    // Chronological order: 000 ms, 500 ms, 504 ms.
    let at_000 = base;
    let at_500 = base.plus_millis(500).expect("500 ms");
    let at_504 = base.plus_millis(504).expect("504 ms");

    // Each bound gets its own store, because the first prune empties the
    // retention set the second one reads.
    let open_seeded = |name: &str| {
        let store = RequestStore::open(dir.path().join(name)).expect("open store");
        seed_terminal(&store, "req_at_000", at_000, at_000);
        seed_terminal(&store, "req_at_500", at_500, at_500);
        seed_terminal(&store, "req_at_504", at_504, at_504);
        store
    };

    let counted = open_seeded("counted.db");
    // The stored text really is the variable-width form this test is about, so
    // a future fixed-width serializer makes it vacuous rather than silently
    // passing for the wrong reason.
    let conn = rusqlite::Connection::open(dir.path().join("counted.db")).expect("raw connection");
    let stored: Vec<String> = {
        let mut stmt = conn
            .prepare("SELECT created_at_utc FROM router_requests ORDER BY request_id")
            .expect("prepare");
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .expect("query");
        rows.map(|row| row.expect("created_at_utc")).collect()
    };
    assert_eq!(
        stored,
        vec![
            at_000.to_rfc3339_utc(),
            at_500.to_rfc3339_utc(),
            at_504.to_rfc3339_utc(),
        ]
    );
    assert_ne!(
        stored[0].len(),
        stored[2].len(),
        "the rows must not all be the same width, or this test is not exercising \
         the variable-width fraction"
    );

    // Count bound: keeping one terminal request must keep the 504 ms one.
    assert_eq!(
        counted.prune_terminal(None, Some(1)).expect("count prune"),
        2,
        "two of the three terminal requests are over the count bound"
    );
    assert!(counted.get_request("req_at_000").expect("get").is_none());
    assert!(counted.get_request("req_at_500").expect("get").is_none());
    assert!(
        counted.get_request("req_at_504").expect("get").is_some(),
        "max_keep = 1 must keep the chronologically newest terminal request"
    );

    // Age bound: a cut at 501 ms must not prune the 504 ms row.
    let aged = open_seeded("aged.db");
    let cut = at_500.plus_millis(1).expect("cut");
    assert_eq!(
        aged.prune_terminal(Some(cut), None).expect("age prune"),
        2,
        "only the 000 ms and 500 ms rows are older than the 501 ms cut"
    );
    assert!(aged.get_request("req_at_000").expect("get").is_none());
    assert!(aged.get_request("req_at_500").expect("get").is_none());
    assert!(
        aged.get_request("req_at_504").expect("get").is_some(),
        "a row after the cut must survive the age bound"
    );

    // Same defect, read-only surface: `list_recent` claims newest first. It
    // needs a third store because both prunes above empty the other two.
    let recent = open_seeded("recent.db");
    assert_eq!(
        recent
            .list_recent(3)
            .expect("list recent")
            .iter()
            .map(|row| row.request_id.as_str())
            .collect::<Vec<_>>(),
        vec!["req_at_504", "req_at_500", "req_at_000"]
    );
}

// ---------------------------------------------------------------------------
// H2 — prune batches instead of one long write transaction
// ---------------------------------------------------------------------------

/// More prunable requests than fit in one batch: everything prunable is gone,
/// nothing prunable survives, no child row is orphaned and no non-terminal
/// request is touched.
#[test]
fn prune_batches_every_prunable_request_away() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");
    let store = RequestStore::open(&db).expect("open store");

    // Deliberately not a multiple of the batch size, so the last batch is
    // partial and the batch boundary falls in the middle of the id space.
    let prunable = PRUNE_BATCH_IDS + 3;
    let base = base_ts();
    let old = base.plus_seconds(100).unwrap();
    let before = base.plus_seconds(200).unwrap();
    for index in 0..prunable {
        let id = format!("mreq_prune_{index:05}");
        seed_terminal(&store, &id, base.plus_seconds(index as i64).unwrap(), old);
    }

    // Terminal but newer than `before`: retained by the age bound.
    seed_terminal(
        &store,
        "mreq_retain_age",
        base,
        base.plus_seconds(300).unwrap(),
    );
    // Non-terminal, old: never prunable.
    let queued = "mreq_keep_queued";
    let parked = "mreq_keep_parked";
    seed_request(
        &store,
        queued,
        queued,
        old,
        base.plus_seconds(3_600).unwrap(),
    );
    seed_request(
        &store,
        parked,
        parked,
        old,
        base.plus_seconds(3_600).unwrap(),
    );
    assert!(store
        .wait_for_quota(parked, 1, base.plus_seconds(30).unwrap(), "{}", old)
        .expect("park"));

    let before_rows = {
        let conn = rusqlite::Connection::open(&db).expect("raw connection");
        (
            table_count(&conn, "router_requests"),
            table_count(&conn, "router_attempts"),
            table_count(&conn, "router_events"),
        )
    };
    assert_eq!(
        before_rows,
        (
            prunable as i64 + 3,
            prunable as i64 + 1,
            prunable as i64 + 1
        ),
        "one attempt and one event row per terminal request"
    );

    let deleted = store
        .prune_terminal(Some(before), None)
        .expect("prune by age");

    assert_eq!(
        deleted, prunable as u64,
        "every prunable request must be deleted, in as many batches as it takes"
    );
    for index in 0..prunable {
        let id = format!("mreq_prune_{index:05}");
        assert!(
            store.get_request(&id).expect("lookup").is_none(),
            "{id} survived the prune"
        );
    }
    assert!(store
        .get_request("mreq_retain_age")
        .expect("lookup")
        .is_some());
    assert_eq!(
        store
            .get_request(queued)
            .expect("lookup")
            .expect("non-terminal")
            .state,
        RequestState::Queued
    );
    assert_eq!(
        store
            .get_request(parked)
            .expect("lookup")
            .expect("non-terminal")
            .state,
        RequestState::WaitingRetry
    );

    // Child rows go with their parents: no orphan survives a batch boundary.
    let conn = rusqlite::Connection::open(&db).expect("raw connection");
    assert_eq!(
        table_count(&conn, "router_attempts"),
        1,
        "orphan attempt row"
    );
    assert_eq!(table_count(&conn, "router_events"), 1, "orphan event row");
    assert_eq!(table_count(&conn, "router_requests"), 3);
}

/// The count bound prunes in batches too, and a second prune over the same rows
/// is a no-op (partial pruning converges instead of double-counting).
#[test]
fn prune_by_count_is_batch_safe_and_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");
    let store = RequestStore::open(&db).expect("open store");

    let base = base_ts();
    let total = PRUNE_BATCH_IDS + 5;
    for index in 0..total {
        let id = format!("mreq_count_{index:05}");
        let at = base.plus_seconds(index as i64).unwrap();
        seed_terminal(&store, &id, at, at);
    }

    let keep = 4;
    let deleted = store
        .prune_terminal(None, Some(keep))
        .expect("prune by count");
    assert_eq!(deleted, (total - keep) as u64);

    let conn = rusqlite::Connection::open(&db).expect("raw connection");
    assert_eq!(table_count(&conn, "router_requests"), keep as i64);
    assert_eq!(table_count(&conn, "router_attempts"), keep as i64);
    assert_eq!(table_count(&conn, "router_events"), keep as i64);
    // The newest `keep` survive, and pruning again changes nothing.
    for index in (total - keep)..total {
        let id = format!("mreq_count_{index:05}");
        assert!(store.get_request(&id).expect("lookup").is_some(), "{id}");
    }
    assert_eq!(
        store.prune_terminal(None, Some(keep)).expect("prune again"),
        0
    );
}

// ---------------------------------------------------------------------------
// H9 — a parked request stays re-drivable
// ---------------------------------------------------------------------------

/// `activate_ready() == false` for a still-parked request must leave the row
/// intact and re-drivable: the runner is woken before the park deadline and has
/// to be able to re-arm. This is the store-side precondition of the re-drive
/// fix; it fails loudly if anyone "fixes" H9 by expiring parked rows instead.
#[test]
fn a_parked_request_stays_non_terminal_and_re_drivable() {
    let store = RequestStore::open_in_memory().expect("open store");
    let base = base_ts();
    let park_at = base.plus_seconds(30).unwrap();
    seed_request(
        &store,
        "mreq_park",
        "idem-park",
        base,
        base.plus_seconds(600).unwrap(),
    );
    assert!(store
        .wait_for_quota("mreq_park", 1, park_at, "{}", base)
        .expect("park"));

    // Woken before the park deadline: not ready, but still alive.
    assert!(
        !store
            .activate_ready("mreq_park", base.plus_millis(1).unwrap())
            .expect("activate early"),
        "a request parked in the future is not ready"
    );
    let parked = store
        .get_request("mreq_park")
        .expect("lookup")
        .expect("row");
    assert_eq!(parked.state, RequestState::WaitingRetry);
    assert!(!parked.state.is_terminal());
    assert_eq!(
        parked.next_eligible_at_utc,
        Some(park_at),
        "the park deadline must survive so the re-arm is possible"
    );

    // The re-drive, once the park elapses.
    assert!(store
        .activate_ready("mreq_park", park_at.plus_millis(1).unwrap())
        .expect("activate"));
    let queued = store
        .get_request("mreq_park")
        .expect("lookup")
        .expect("row");
    assert_eq!(queued.state, RequestState::Queued);
    assert_eq!(queued.next_eligible_at_utc, None);
}

/// The other `activate_ready() == false`: the deadline passed, so the store
/// writes `Expired` itself. Both meanings collapse into one bool, which is
/// exactly why the caller must re-drive instead of abandoning.
#[test]
fn activate_ready_expires_a_parked_request_past_its_deadline() {
    let store = RequestStore::open_in_memory().expect("open store");
    let base = base_ts();
    let deadline = base.plus_seconds(60).unwrap();
    seed_request(&store, "mreq_expire", "idem-expire", base, deadline);
    assert!(store
        .wait_for_quota("mreq_expire", 1, base.plus_seconds(30).unwrap(), "{}", base)
        .expect("park"));

    assert!(!store
        .activate_ready("mreq_expire", deadline.plus_millis(1).unwrap())
        .expect("activate past deadline"));
    let expired = store
        .get_request("mreq_expire")
        .expect("lookup")
        .expect("row");
    assert_eq!(expired.state, RequestState::Expired);
    assert!(expired.state.is_terminal());
}

// ---------------------------------------------------------------------------
// H9 end-to-end: a parked request is never abandoned
// ---------------------------------------------------------------------------

struct NoCredentials;

impl CredentialResolver for NoCredentials {
    fn resolve(
        &self,
        reference: &CredentialReference,
    ) -> Result<CredentialMaterial, CredentialError> {
        Err(CredentialError::NotFound(reference.name().to_string()))
    }
}

fn gateway() -> Arc<ModelGatewayService> {
    let instance = ProviderInstanceConfig {
        instance_id: ProviderInstanceId::new("scripted-main"),
        provider_id: "scripted".to_string(),
        protocol: ProviderProtocol::Scripted,
        endpoint: None,
        credential_ref: None,
        model_id: "scripted/main".to_string(),
        fallback_model_ids: Vec::new(),
        timeouts: RequestTimeouts::default(),
        max_output_tokens: None,
    };
    Arc::new(ModelGatewayService::new(
        Arc::new(StaticModelCatalog::builtin()),
        GatewayConfig {
            instances: vec![instance],
            default_instance_id: Some("scripted-main".to_string()),
            limits: GatewayLimits::default(),
            retry: RetryPolicy::default(),
            fallback_enabled: false,
            buffer_events: 64,
            reliability: ReliabilityPolicy::default(),
            access: ModelAccessPolicy::default(),
        },
        vec![Arc::new(
            wind_adapters::providers::ScriptedAdapter::from_scenario_id("text-basic").unwrap(),
        )],
        Arc::new(NoCredentials),
        Arc::new(RouterIdSource::new()) as Arc<dyn IdSource>,
    ))
}

fn create_request(request_id: &str, key: &str, budget_ms: u64) -> CreateRequest {
    CreateRequest {
        request_id: request_id.to_string(),
        session_id: SessionId::new("ses_p04_store").unwrap(),
        turn_id: TurnId::new("trn_p04_store").unwrap(),
        idempotency_key: key.to_string(),
        payload_hash: String::new(),
        model_id: "scripted/main".to_string(),
        provider_id: Some("scripted".to_string()),
        messages: vec![ChatMessage {
            role: ChatRole::User,
            blocks: vec![ContentBlock::Text {
                text: "hello".to_string(),
            }],
        }],
        tools: Vec::new(),
        settings: GenerationOptions::default(),
        provider_options: None,
        timeouts: RequestTimeouts::default(),
        budget: RequestBudget {
            time_budget_ms: Some(budget_ms),
            ..RequestBudget::default()
        },
        routing_profile: None,
        correlation_id: "corr_p04_store".to_string(),
    }
    .with_computed_hash()
}

/// A request parked for a quota wait, woken by a signal that does **not** make
/// it eligible yet, must still reach a terminal state.
///
/// The wake-up is `RequestRegistry::expire_with` under a generation that does
/// not own the row: `RequestStore::expire` is fenced, so nothing is written,
/// but `state.rs:490-492` cancels the runner's cancel token anyway. The runner
/// leaves `wait_for_pool_change`, sees a still-parked non-terminal request, gets
/// `false` from `activate_ready` and returns — stranding the request in
/// `WaitingRetry` with no dispatch, no event and no terminal state.
///
/// Ignored because the fix is not in `persistence.rs`. Required, in order:
///
/// 1. `state.rs:487-492` — only cancel the token when `expired` is true, so a
///    fenced write cannot wake and abandon a request it does not own.
/// 2. `router.rs:688-690` and `router.rs:960-962` — re-drive the loop when
///    `activate_ready` is false instead of returning: the loop head already
///    re-checks terminality and the deadline, so a parked request expires at its
///    deadline instead of disappearing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_parked_request_woken_early_still_reaches_a_terminal_state() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let pool = CredentialPool::new(vec![CredentialConfig::new(
        "cred_scripted",
        "env://SCRIPTED_KEY",
        "scripted",
        "scripted:shared",
    )]);
    pool.record_rate_limit("cred_scripted", Some(1_500), Timestamp::now_utc());

    let service = Arc::new(
        RouterService::open(gateway(), None, &db)
            .expect("open router")
            .with_pool(pool),
    );
    service.resume();
    service
        .submit(&create_request("mreq_woken", "idem-woken", 8_000))
        .expect("submit");

    // Parked on the credential cooldown, with a retry moment still in the future.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let status = service
            .status("mreq_woken")
            .expect("status")
            .expect("request");
        if status.state == RequestState::WaitingRetry {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "never parked (state={:?})",
            status.state
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // A fenced expiry write: the row is untouched, but before the fix the runner
    // was woken anyway. Any generation other than the owner's fences the write
    // (`owner_generation` is an `INTEGER`, so this must stay in range).
    let foreign_generation = service.registry().generation() + 1_000;
    service
        .registry()
        .expire_with(
            "mreq_woken",
            foreign_generation,
            ProviderError::new(ProviderErrorKind::Timeout, "fenced probe"),
        )
        .expect("fenced expire");

    // The request must not vanish: it either dispatches once the cooldown
    // elapses or expires at its deadline. Poll long enough that a request that
    // is still parked when the cooldown has long elapsed is unambiguously
    // stranded rather than merely slow.
    let give_up = Instant::now() + Duration::from_secs(6);
    loop {
        let status = service
            .status("mreq_woken")
            .expect("status")
            .expect("request");
        if status.state.is_terminal() {
            break;
        }
        if Instant::now() > give_up {
            panic!(
                "request stranded in {:?}: a parked request must always reach a terminal state",
                status.state
            );
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Backend that fails every dispatch with a retryable transient error, so the
/// runner parks in retry backoff and re-dispatches once the backoff elapses.
struct AlwaysTransient {
    calls: Arc<AtomicU32>,
}

impl RouterBackend for AlwaysTransient {
    fn run(
        &self,
        _request: &ModelRequest,
        _consumer: &mut dyn GatewayConsumer,
        _cancel: &CancelToken,
    ) -> Result<GatewayOutcome, GatewayError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(GatewayError {
            error: ProviderError::new(ProviderErrorKind::ProviderInternal, "HTTP 500"),
            committed: false,
            commitment_reason: None,
            attempts: Vec::new(),
            exhausted: false,
        })
    }
}

/// A request parked in retry backoff and then cancelled must reach a terminal
/// state — it must not vanish.
///
/// This is **coverage, not a reproduction**: the backoff path is already correct
/// (`router.rs:935-964`) and no fix to `router.rs` was needed. A cancel can land
/// at three points, and all three end terminal:
///
/// 1. *before* `schedule_retry` — the write is fenced on `state = 'Running'`
///    (`persistence.rs:636`), so it cannot overwrite the durable `Cancelled`, and
///    `router.rs:936` sees that state;
/// 2. *during* `sleep_backoff` — the sleep returns at once
///    (`runner_support.rs:132`), `activate_ready` is `false` (the request is
///    `Cancelled`, or merely still parked), and the re-drive lands on the loop
///    head's terminality check at `router.rs:562`;
/// 3. *after* it — the loop head runs either way.
///
/// All three depend on the cancel being *durable*, which `request_cancel`
/// guarantees by writing the state (`state.rs:519-523`); that is what makes
/// deleting the old `if cancel.is_cancelled() { return Ok(()) }` safe. The test
/// above covers the complement — a token that flips with no landed write — which
/// the `expire_with` fix made unreachable.
///
/// The assertions are strict rather than "some terminal state": exactly
/// `Cancelled`, long before the 3s backoff elapses, with no second attempt. A
/// runner that simply slept out the backoff and dispatched again fails the same
/// assertions, so this pins the liveness contract, not a wire format.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_backoff_parked_request_cancelled_reaches_a_terminal_state() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");

    let calls = Arc::new(AtomicU32::new(0));
    // 3s base == 3s max, so the first backoff parks for the full 3s: long enough
    // that a cancel landing inside it cannot be confused with the backoff elapsing.
    let service = Arc::new(
        RouterService::open(
            Arc::new(AlwaysTransient {
                calls: Arc::clone(&calls),
            }),
            None,
            &db,
        )
        .expect("open router")
        .with_dispatch_policy(DispatchPolicy {
            retry: RetryPolicy {
                max_attempts: 3,
                base_backoff_ms: 3_000,
                max_backoff_ms: 3_000,
            },
            ..DispatchPolicy::default()
        }),
    );

    // A budget far past the backoff, so the deadline cannot be what ends the
    // request: only the cancel can.
    service
        .submit(&create_request(
            "mreq_backoff_cancel",
            "idem-backoff-cancel",
            30_000,
        ))
        .expect("submit");

    // Parked in the backoff, with the retry moment still in the future. One call
    // and no pool attached, so the only park available is the retry backoff.
    let park_deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let status = service
            .status("mreq_backoff_cancel")
            .expect("status")
            .expect("request");
        if status.state == RequestState::WaitingRetry {
            assert!(
                status.next_eligible_at_utc.is_some(),
                "a backoff park must record the retry moment"
            );
            break;
        }
        assert!(
            Instant::now() < park_deadline,
            "never parked (state={:?})",
            status.state
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "parking in backoff must not open a second attempt"
    );

    let cancelled_at = Instant::now();
    service
        .cancel("mreq_backoff_cancel")
        .expect("cancel")
        .expect("request");

    let terminal = loop {
        let status = service
            .status("mreq_backoff_cancel")
            .expect("status")
            .expect("request must not vanish while it is still live");
        if status.state.is_terminal() {
            break status;
        }
        assert!(
            cancelled_at.elapsed() < Duration::from_secs(3),
            "a cancelled backoff park must go terminal at once, not wait out the \
             backoff (state={:?})",
            status.state
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    };

    assert_eq!(
        terminal.state,
        RequestState::Cancelled,
        "the durable outcome of a cancel is `Cancelled`, not a synthesised failure"
    );
    assert!(
        cancelled_at.elapsed() < Duration::from_secs(3),
        "the backoff must be interrupted, not slept out (took {:?})",
        cancelled_at.elapsed()
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "a cancelled request must not be dispatched again"
    );

    // Past the point where the backoff would have elapsed: still terminal, still
    // present. This is the "did it vanish?" half of the invariant — a runner that
    // abandoned the request would leave it parked in `WaitingRetry` forever.
    tokio::time::sleep(Duration::from_secs(3)).await;
    let settled = service
        .status("mreq_backoff_cancel")
        .expect("status")
        .expect("the request row must still be there");
    assert!(
        settled.state.is_terminal(),
        "a parked request must never be left behind, found {:?}",
        settled.state
    );
    assert_eq!(settled.attempts_count, 1, "one attempt, then the cancel");
}
