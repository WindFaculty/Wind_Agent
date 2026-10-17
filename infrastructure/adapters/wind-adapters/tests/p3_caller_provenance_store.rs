//! P3.4 — the caller identity that rides a raw model-attempt row.
//!
//! Migration 0015 refused to add `agent_version`, `tool_schema_version`,
//! `prompt_version`, `task_class` and `workflow` as columns, because the router
//! never received them: four permanently-NULL columns would have documented an
//! intention rather than a capability. Migration 0016 gives the set ONE nullable
//! `caller_provenance_json` column once `CallerProvenance` actually travels
//! beside the frozen `ModelRequest`. The column is therefore the only place a
//! raw attempt row can say WHO issued the call, and `SampleIdentity`
//! (`routing/model_profile/identity.rs`) splits populations on two of those
//! fields — so a store that loses or invents them is wrong in the way its
//! consumer is most sensitive to.
//!
//! Five properties are asserted here, and each one is a claim the roadmap row
//! depends on:
//!
//!   * a stated identity survives the commit AND a restart — a value still
//!     visible through a live handle proves only that something wrote to an open
//!     database, while a value readable from a second open proves it committed;
//!   * NULL is a first-class value. A row written before the column existed reads
//!     `None`, and `None` is never a version named "unknown" — it is not an
//!     empty document either, because `{}` decodes into an all-absent
//!     `CallerProvenance` that no longer reads as "the caller said nothing";
//!   * a document this reader cannot decode is a READ FAILURE, not an absent
//!     claim. Returning `None` for unparseable bytes would make a row whose
//!     identity nobody can read indistinguishable from a row nobody ever filled in;
//!   * the identity rides the same `(request_id, request_attempt)` primary key as
//!     the rest of the row, so a duplicate attempt is still a refused conflict and
//!     the first observation survives intact;
//!   * a partial claim keeps its components and marks the rest absent, and the
//!     dispatch path normalizes an all-blank identity to no identity at all.
//!
//! The rows here are written through `ModelRequestAttemptRepository::insert`,
//! except where a test needs a row the current writer cannot produce (a pre-0016
//! row, a poisoned document); those go in through raw SQL on the same
//! `WriteTx`, so the reader under test is the production reader either way.

use std::sync::Arc;

use tempfile::TempDir;
use wind_adapters::persistence::model::{
    ModelRequestAttemptRepository, ModelRequestAttemptRow, SqliteModelAttemptSink,
};
use wind_model::application::ModelProfileInstrumentation;
use wind_model::domain::CallerProvenance;
use wind_model::routing::model_profile::{ModelOutcome, ToolEmission};
use wind_platform::database::{OwnerInfo, Storage, StorageError, StorageOptions, StoragePaths};

/// Unix epoch milliseconds the seeded rows carry. Every test in this file uses
/// one clock, so "newer" never depends on the wall clock.
const NOW_MS: u64 = 1_800_000_000_000;

/// The route the seeded rows name. The provenance column may only ADD what the
/// caller claims, never restate or contradict this.
const MODEL: &str = "kira/mimo-v2.6-flash-sale";

#[test]
fn upgrading_a_version_15_database_preserves_its_attempt_with_null_provenance() {
    use wind_platform::database::migration::{current_version, migrate};
    let mut connection = rusqlite::Connection::open_in_memory().unwrap();
    migrate(&mut connection, Some(15)).unwrap();
    assert_eq!(current_version(&connection).unwrap(), 15);
    connection
        .execute(
            "INSERT INTO model_request_attempts(
            request_id, request_attempt, route_attempt, model_id, provider_id,
            instance_id, outcome, tool_emission, latency_ms, recorded_at, recorded_at_ms)
         VALUES ('req_upgrade', 1, 1, ?1, 'kira', 'kira-main', 'success',
            'tool_call_emitted', 42, '2026-10-06T00:00:00Z', ?2)",
            rusqlite::params![MODEL, NOW_MS as i64],
        )
        .unwrap();
    // 0016 adds caller provenance; the later migrations are additive and
    // unrelated to this row, so a 0015 database takes all of them on upgrade.
    let applied = migrate(&mut connection, None).unwrap();
    // 0016 adds caller provenance; 0017 (turn lease), 0018 (local decision),
    // 0019 (assets), 0020 (Film Studio), 0021 (final outputs), 0022 (render),
    // and 0023 (edit jobs)
    // are unrelated additive migrations.
    assert_eq!(
        applied.iter().map(|m| m.version).collect::<Vec<_>>(),
        vec![16, 17, 18, 19, 20, 21, 22, 23]
    );
    assert_eq!(current_version(&connection).unwrap(), 23);
    let stored: (i64, Option<String>) = connection
        .query_row(
            "SELECT latency_ms, caller_provenance_json FROM model_request_attempts
         WHERE request_id = 'req_upgrade'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(stored, (42, None));
    assert!(migrate(&mut connection, None).unwrap().is_empty());
}

/// A storage root the test owns for its whole body, plus an open handle.
fn fixture() -> (TempDir, Arc<Storage>) {
    let root = tempfile::tempdir().unwrap();
    let storage = open(&root);
    (root, storage)
}

fn open(root: &TempDir) -> Arc<Storage> {
    let paths = StoragePaths::from_workspace(root.path(), ".wind").unwrap();
    Arc::new(
        Storage::open(
            paths,
            StorageOptions::default(),
            OwnerInfo::new("p3-4-provenance"),
        )
        .unwrap(),
    )
}

/// A complete attempt row with NO caller identity, matching the pre-existing
/// fixtures in `model_attempt_store.rs`: a call that declared nothing is a real
/// reading, not a missing one.
fn row(request_id: &str, attempt: u32) -> ModelRequestAttemptRow {
    ModelRequestAttemptRow {
        request_id: request_id.to_string(),
        request_attempt: attempt,
        route_attempt: 1,
        model_id: MODEL.to_string(),
        provider_id: "kira".to_string(),
        instance_id: "kira-main".to_string(),
        outcome: ModelOutcome::Success {
            tool_args_invalid: false,
        },
        tool_emission: ToolEmission::ToolCallEmitted,
        latency_ms: 20_067,
        fallback: false,
        committed: true,
        error_kind: None,
        failure_phase: None,
        input_tokens: Some(1_024),
        output_tokens: Some(256),
        cache_read_tokens: None,
        cache_write_tokens: None,
        reasoning_tokens: None,
        total_tokens: Some(1_280),
        cost_usd: None,
        cost_source: None,
        recorded_at_ms: NOW_MS,
        caller_provenance: None,
    }
}

/// Every component a caller may state.
fn stated() -> CallerProvenance {
    CallerProvenance::new()
        .with_agent_version("wind-agent/0.1.0")
        .with_tool_schema_version("tools/3")
        .with_task_class("coding")
        .with_workflow("coding_loop")
        .with_prompt_version("prompt/9")
}

fn seed(storage: &Storage, request_id: &str, attempt: u32, provenance: Option<CallerProvenance>) {
    let seeded = ModelRequestAttemptRow {
        caller_provenance: provenance,
        ..row(request_id, attempt)
    };
    storage
        .commit(move |tx| ModelRequestAttemptRepository.insert(tx, &seeded))
        .expect("the attempt is inserted");
}

fn read_one(storage: &Storage, request_id: &str) -> ModelRequestAttemptRow {
    let found = storage
        .read(|conn| ModelRequestAttemptRepository.list_for_request(conn, request_id))
        .expect("the attempt is readable");
    assert_eq!(found.len(), 1, "expected exactly one row for {request_id}");
    found.into_iter().next().expect("one row")
}

/// The raw column, so a test can tell SQL NULL from a document that merely
/// decodes to an all-absent struct.
fn raw_document(storage: &Storage, request_id: &str) -> Option<String> {
    let request_id = request_id.to_string();
    storage
        .read(move |conn| {
            let value: Option<String> = conn
                .raw()
                .query_row(
                    "SELECT caller_provenance_json FROM model_request_attempts
                     WHERE request_id = ?1",
                    rusqlite::params![request_id],
                    |row| row.get(0),
                )
                .map_err(StorageError::from)?;
            Ok(value)
        })
        .expect("the column is readable")
}

/// Overwrite the column with bytes no `CallerProvenance` would produce.
fn poison(storage: &Storage, request_id: &str, document: &str) {
    let request_id = request_id.to_string();
    let document = document.to_string();
    storage
        .commit(move |tx| {
            tx.raw()
                .execute(
                    "UPDATE model_request_attempts SET caller_provenance_json = ?1
                     WHERE request_id = ?2",
                    rusqlite::params![document, request_id],
                )
                .map_err(StorageError::from)?;
            Ok(())
        })
        .expect("the column is writable");
}

/// Instrumentation whose durable destination is the real SQLite sink, so the
/// tests that assert on the dispatch path exercise
/// `SqliteModelAttemptSink::persist` rather than the repository.
fn instrumented(storage: &Arc<Storage>) -> ModelProfileInstrumentation {
    ModelProfileInstrumentation::new()
        .with_sink(Arc::new(SqliteModelAttemptSink::new(Arc::clone(storage))))
}

/// A stated identity survives the commit and a restart, and both readers of the
/// table decode it.
///
/// `list_for_request` and `list_for_model` share `decode_row`, so this also
/// pins that the per-model reader used by the P3.3 replay keeps the column's
/// position in `ATTEMPT_COLUMNS` aligned.
#[test]
fn a_stated_identity_survives_the_commit_and_a_restart() {
    let (root, storage) = fixture();
    let claimed = stated();
    seed(&storage, "req_identity", 1, Some(claimed.clone()));

    let row = read_one(&storage, "req_identity");
    assert_eq!(
        row.caller_provenance.as_ref(),
        Some(&claimed),
        "every component the caller stated must come back verbatim"
    );

    let by_model = storage
        .read(|conn| ModelRequestAttemptRepository.list_for_model(conn, MODEL, 10))
        .expect("the per-model reader runs");
    assert_eq!(by_model.len(), 1);
    assert_eq!(by_model[0].caller_provenance.as_ref(), Some(&claimed));

    // Reading after the handle is gone is what makes this a durability claim:
    // a value still visible through an open connection proves only that
    // something wrote to an open database.
    drop(storage);
    let reopened = open(&root);
    let after_restart = read_one(&reopened, "req_identity");
    assert_eq!(
        after_restart.caller_provenance.as_ref(),
        Some(&claimed),
        "the identity must be committed, not cached"
    );
    // And the row it describes is the same row: one JSON column rides the same
    // attempt key as the rest of the facts, not a second record beside it.
    assert_eq!(after_restart.request_attempt, 1);
    assert_eq!(after_restart.latency_ms, 20_067);
    assert_eq!(after_restart.recorded_at_ms, NOW_MS);
    assert_eq!(after_restart.input_tokens, Some(1_024));
}

/// NULL is the value a row without a stated identity carries, and it is a real
/// answer rather than a placeholder.
///
/// Two rows are covered: one written by raw SQL in the exact shape migration
/// 0015's own INSERT could have produced (the column absent from the statement,
/// so the value is SQL NULL), and one written by the current writer from a row
/// whose caller declared nothing.
#[test]
fn a_row_without_a_stated_identity_reads_null_not_an_unknown_version() {
    let (_root, storage) = fixture();

    // The 0015-era insert: `caller_provenance_json` is not named at all.
    storage
        .commit(|tx| {
            tx.raw()
                .execute(
                    "INSERT INTO model_request_attempts(
                         request_id, request_attempt, route_attempt, model_id, provider_id,
                         instance_id, outcome, tool_emission, latency_ms, recorded_at,
                         recorded_at_ms)
                     VALUES (?1, 1, 1, ?2, 'kira', 'kira-main', 'success', 'tool_call_emitted',
                             42, '2027-01-15T10:40:00Z', ?3)",
                    rusqlite::params!["req_legacy", MODEL, 1_800_000_000_000i64],
                )
                .map_err(StorageError::from)?;
            Ok(())
        })
        .expect("the legacy row is inserted");
    seed(&storage, "req_silent", 1, None);

    for request_id in ["req_legacy", "req_silent"] {
        assert_eq!(
            raw_document(&storage, request_id),
            None,
            "{request_id}: the column must be SQL NULL -- not '{{}}', which decodes \
             back into five absent claims, and not a version named \"unknown\", which \
             is an identity nobody claimed"
        );
        let row = read_one(&storage, request_id);
        assert_eq!(
            row.caller_provenance, None,
            "{request_id}: absent provenance must read as absent, never as a guess"
        );
        // A row with no identity is still a row the store can answer for.
        assert!(row.request_attempt >= 1);
        assert_eq!(row.model_id, MODEL);
    }
    assert_eq!(
        read_one(&storage, "req_legacy").latency_ms,
        42,
        "a row with no identity is still a row the store answers for"
    );

    assert_eq!(
        storage
            .read(|conn| ModelRequestAttemptRepository.count(conn))
            .unwrap(),
        2,
        "an absent identity must not cost the row itself"
    );
}

/// A document this reader cannot decode is a READ FAILURE, not an absent claim.
///
/// Each case below is a way the bytes on disk can disagree with
/// `CallerProvenance`'s serde contract: truncated, misspelled key, wrong value
/// type, and valid JSON that is not the object. `deny_unknown_fields` is what
/// turns the second case into a failure instead of a silently absent component —
/// the failure mode the column exists to prevent.
///
/// The control row beside the poisoned one is the counterweight: the refusal is
/// about the unreadable document, not about a database that stopped answering.
#[test]
fn an_unreadable_identity_document_is_a_read_failure_not_an_absent_claim() {
    let (_root, storage) = fixture();
    let claimed = stated();
    seed(&storage, "req_poison", 1, Some(claimed.clone()));
    seed(&storage, "req_control", 1, Some(stated()));

    for document in [
        // Truncated mid-object: the write was cut short.
        r#"{"agent_version": "wind-agent/0.1.0""#,
        // Misspelled key. Without `deny_unknown_fields` this decodes into a
        // provenance with nothing stated, which reads exactly like a caller that
        // said nothing.
        r#"{"agentversion":"wind-agent/0.1.0"}"#,
        // Right key, wrong value type.
        r#"{"agent_version": 7}"#,
        // Valid JSON, but not the object this column is defined to hold.
        r#""wind-agent/0.1.0""#,
    ] {
        poison(&storage, "req_poison", document);
        let error = storage
            .read(|conn| ModelRequestAttemptRepository.list_for_request(conn, "req_poison"))
            .expect_err(
                "a document this reader cannot decode must fail the read rather \
                 than read back as an absent claim",
            );
        assert!(
            matches!(error, StorageError::Corrupt(_)),
            "{document:?} must fail closed as corrupt, got {error:?}"
        );
    }

    // Scoped to the unreadable row: a readable identity beside it still answers,
    // so the refusal above is a per-row verdict and not a dead store.
    assert_eq!(
        read_one(&storage, "req_control").caller_provenance.as_ref(),
        Some(&claimed),
        "one unreadable row must not make an unrelated identity unreadable"
    );
}

/// The identity rides the same primary key as the rest of the row.
///
/// Migration 0016 is additive on `(request_id, request_attempt)`, so a second
/// identity for one attempt is still a refused conflict — never a second
/// identity for the same attempt, and never an overwrite of the first
/// observation.
#[test]
fn a_repeated_attempt_is_refused_and_keeps_the_first_identity() {
    let (_root, storage) = fixture();
    let first = CallerProvenance::new()
        .with_agent_version("wind-agent/0.1.0")
        .with_task_class("coding");
    let second = CallerProvenance::new()
        .with_agent_version("wind-agent/9.9.9")
        .with_task_class("chat");
    seed(&storage, "req_conflict", 1, Some(first.clone()));

    let conflicting = ModelRequestAttemptRow {
        caller_provenance: Some(second),
        ..row("req_conflict", 1)
    };
    let outcome = storage.commit(move |tx| ModelRequestAttemptRepository.insert(tx, &conflicting));

    assert!(
        outcome.is_err(),
        "(request_id, request_attempt) is unchanged by 0016, so a second identity \
         for one attempt must be refused rather than stored or merged"
    );

    let stored = read_one(&storage, "req_conflict");
    assert_eq!(
        stored.caller_provenance.as_ref(),
        Some(&first),
        "the refused write must leave the first observation exactly as recorded"
    );
    assert_eq!(
        stored.latency_ms, 20_067,
        "the whole row is untouched, not just the provenance column"
    );
    assert_eq!(
        storage
            .read(|conn| ModelRequestAttemptRepository.count(conn))
            .unwrap(),
        1,
        "a refused conflict must not leave a second row behind"
    );

    // A different attempt of the same request is a different key, so its own
    // identity is accepted: the refusal is per attempt, not per request.
    seed(
        &storage,
        "req_conflict",
        2,
        Some(CallerProvenance::new().with_agent_version("wind-agent/9.9.9")),
    );
    let chain = storage
        .read(|conn| ModelRequestAttemptRepository.list_for_request(conn, "req_conflict"))
        .expect("the chain is readable");
    assert_eq!(chain.len(), 2);
    assert_eq!(
        chain[0]
            .caller_provenance
            .as_ref()
            .and_then(|p| p.agent_version.as_deref()),
        Some("wind-agent/0.1.0")
    );
    assert_eq!(
        chain[1]
            .caller_provenance
            .as_ref()
            .and_then(|p| p.agent_version.as_deref()),
        Some("wind-agent/9.9.9"),
        "each physical attempt keeps the identity that was stated for it"
    );
}

/// A partial claim keeps its components and marks the rest absent.
///
/// Every field of `CallerProvenance` is optional and independently absent, so a
/// caller that knows its build but not its task class must be stored as exactly
/// that — not dropped for being incomplete, and not completed with a guess.
/// This test goes through the dispatch path (`record_attempt_with_provenance`
/// plus the real SQLite sink) rather than the repository, so it also pins that
/// the provenance is copied onto the raw fact and nowhere else.
#[test]
fn a_partial_claim_keeps_its_components_and_marks_the_rest_absent() {
    let (_root, storage) = fixture();
    let partial = CallerProvenance::new()
        .with_agent_version("wind-agent/0.1.0")
        .with_task_class("coding");
    let instrumentation = instrumented(&storage);

    instrumentation.record_attempt_with_provenance(
        "req_partial",
        1,
        1,
        MODEL,
        "kira",
        "kira-main",
        ModelOutcome::Success {
            tool_args_invalid: false,
        },
        ToolEmission::ToolCallEmitted,
        20_067,
        false,
        true,
        None,
        None,
        None,
        Some(&partial),
        NOW_MS,
    );

    let stored = read_one(&storage, "req_partial");
    let claim = stored
        .caller_provenance
        .as_ref()
        .expect("a stated claim is stored, not discarded for being incomplete");
    assert_eq!(claim.agent_version.as_deref(), Some("wind-agent/0.1.0"));
    assert_eq!(claim.task_class.as_deref(), Some("coding"));
    assert_eq!(
        claim.tool_schema_version, None,
        "the caller stated no tool contract: absent, not an empty string"
    );
    assert_eq!(claim.workflow, None);
    assert_eq!(claim.prompt_version, None);
    assert!(
        !claim.is_empty(),
        "one real component keeps the identity meaningful"
    );
    // The raw facts of the same attempt survived alongside it.
    assert_eq!(stored.request_attempt, 1);
    assert_eq!(stored.latency_ms, 20_067);
    assert_eq!(stored.tool_emission, ToolEmission::ToolCallEmitted);

    // One JSON object, and only what the CALLER claims. Migration 0016's whole
    // argument for one column instead of five is that the set is the unit; a
    // column that also restated the route would let a caller attribute a call
    // to a model that never served it.
    let document =
        raw_document(&storage, "req_partial").expect("a stated claim is a document, not NULL");
    assert!(
        document.starts_with('{') && document.ends_with('}'),
        "the set must be one JSON object: {document}"
    );
    for route_fact in ["provider", "model_id", "instance_id", "model_revision"] {
        assert!(
            !document.contains(route_fact),
            "the column may only add what the caller claims, never restate the \
             route ({route_fact}): {document}"
        )
    }
}

/// An identity that names nothing is stored as no identity at all.
///
/// `record_attempt_with_provenance` normalizes a blank component away before
/// the row is written, and an all-blank set collapses to `None`. That is the
/// fail-closed direction: an empty string would render as a version that exists
/// and is blank, and `{}` would decode back into an all-absent struct that no
/// longer reads as "the caller said nothing". Refusing to invent an identity is
/// also not a persistence failure, so it must not inflate the loss counter.
#[test]
fn an_identity_that_names_nothing_is_stored_as_null() {
    let (_root, storage) = fixture();
    let blank = CallerProvenance::new()
        .with_agent_version("   ")
        .with_tool_schema_version("")
        .with_task_class("\t")
        .with_workflow("   ")
        .with_prompt_version("");
    let instrumentation = instrumented(&storage);

    instrumentation.record_attempt_with_provenance(
        "req_blank",
        1,
        1,
        MODEL,
        "kira",
        "kira-main",
        ModelOutcome::Success {
            tool_args_invalid: false,
        },
        ToolEmission::ToolCallEmitted,
        11,
        false,
        true,
        None,
        None,
        None,
        Some(&blank),
        NOW_MS,
    );

    assert_eq!(
        raw_document(&storage, "req_blank"),
        None,
        "an identity whose every component is blank must be SQL NULL"
    );
    assert_eq!(read_one(&storage, "req_blank").caller_provenance, None);
    assert_eq!(
        instrumentation.persist_failures(),
        0,
        "declining to invent an identity is not a lost row"
    );
    assert!(
        instrumentation.has_durable_sink(),
        "the refusal above is about the document, not about a missing sink"
    );

    // The raw facts of the attempt are still there: normalizing the identity
    // must not cost the row.
    assert_eq!(
        storage
            .read(|conn| ModelRequestAttemptRepository.count(conn))
            .unwrap(),
        1
    );
}
