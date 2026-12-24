use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use tempfile::tempdir;
use windagent_db::{Db, DbError, DbOptions, Migration};

fn alpha() -> Vec<Migration> {
    vec![
        Migration::sql(
            1,
            "CREATE TABLE alpha_items (id INTEGER PRIMARY KEY, note TEXT NOT NULL);",
        ),
        Migration::sql(2, "INSERT INTO alpha_items (id, note) VALUES (1, 'once');"),
    ]
}

fn beta() -> Vec<Migration> {
    vec![
        Migration::sql(1, "CREATE TABLE beta_items (id INTEGER PRIMARY KEY);"),
        Migration::function(2, |tx| {
            tx.execute_batch("INSERT INTO beta_items (id) VALUES (7);")?;
            Ok(())
        }),
    ]
}

#[test]
fn opens_with_the_pragmas_of_existing_stores() {
    let dir = tempdir().expect("temp");
    let db = Db::open(dir.path().join("new.sqlite")).expect("open");
    db.read(|conn| {
        let mode: String = conn.query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
        let sync: i64 = conn.query_row("PRAGMA synchronous", [], |row| row.get(0))?;
        let fk: i64 = conn.query_row("PRAGMA foreign_keys", [], |row| row.get(0))?;
        let timeout: i64 = conn.query_row("PRAGMA busy_timeout", [], |row| row.get(0))?;
        assert_eq!(mode.to_ascii_lowercase(), "wal");
        assert_eq!(sync, 1, "NORMAL");
        assert_eq!(fk, 1, "foreign keys default on");
        assert_eq!(timeout, 5000);
        Ok(())
    })
    .expect("pragmas");

    let off = Db::open_with(
        dir.path().join("off.sqlite"),
        DbOptions {
            busy_timeout: Duration::from_millis(123),
            foreign_keys: false,
        },
    )
    .expect("open off");
    off.read(|conn| {
        let fk: i64 = conn.query_row("PRAGMA foreign_keys", [], |row| row.get(0))?;
        let timeout: i64 = conn.query_row("PRAGMA busy_timeout", [], |row| row.get(0))?;
        assert_eq!(fk, 0);
        assert_eq!(timeout, 123);
        Ok(())
    })
    .expect("pragmas off");
}

#[test]
fn two_domains_share_one_file_with_independent_versions() {
    let dir = tempdir().expect("temp");
    let path = dir.path().join("shared.sqlite");
    let db = Db::open(&path).expect("open");
    assert_eq!(db.version("alpha").expect("version"), 0);
    assert_eq!(db.version("beta").expect("version"), 0);
    assert_eq!(db.migrate("alpha", &alpha()).expect("alpha"), 2);
    assert_eq!(db.migrate("beta", &beta()).expect("beta"), 2);
    assert_eq!(db.version("alpha").expect("alpha"), 2);
    assert_eq!(db.version("beta").expect("beta"), 2);
    // Running again is a no-op and does not duplicate the inserted row.
    assert_eq!(db.migrate("alpha", &alpha()).expect("alpha again"), 2);
    db.read(|conn| {
        let alpha: i64 =
            conn.query_row("SELECT COUNT(*) FROM alpha_items", [], |row| row.get(0))?;
        let beta: i64 = conn.query_row("SELECT COUNT(*) FROM beta_items", [], |row| row.get(0))?;
        assert_eq!(alpha, 1);
        assert_eq!(beta, 1);
        Ok(())
    })
    .expect("rows");
}

#[test]
fn a_failed_migration_leaves_nothing_behind() {
    let dir = tempdir().expect("temp");
    let db = Db::open(dir.path().join("fail.sqlite")).expect("open");
    let failing = vec![
        Migration::sql(1, "CREATE TABLE first_part (id INTEGER);"),
        Migration::sql(
            2,
            "CREATE TABLE second_part (id INTEGER); INSERT INTO missing_table VALUES (1);",
        ),
    ];
    let error = db.migrate("broken", &failing).expect_err("must fail");
    assert!(matches!(error, DbError::Sqlite(_)), "{error:?}");
    assert_eq!(db.version("broken").expect("version"), 0);
    db.read(|conn| {
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name IN ('first_part','second_part')",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(count, 0, "all pending migrations roll back together");
        Ok(())
    })
    .expect("tables absent");

    // A failing Rust migration must roll back the same way.
    let failing_fn = vec![
        Migration::sql(1, "CREATE TABLE kept_part (id INTEGER);"),
        Migration::function(2, |tx| {
            tx.execute_batch("CREATE TABLE fn_part (id INTEGER);")?;
            Err(DbError::InvalidMigrations("boom".to_string()))
        }),
    ];
    assert!(db.migrate("broken_fn", &failing_fn).is_err());
    assert_eq!(db.version("broken_fn").expect("version"), 0);
    db.read(|conn| {
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name IN ('kept_part','fn_part')",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(count, 0);
        Ok(())
    })
    .expect("tables absent");

    // An already applied older version stays when the next migration fails.
    let db = Db::open(dir.path().join("upgrade.sqlite")).expect("open");
    assert_eq!(
        db.migrate(
            "domain",
            &[Migration::sql(1, "CREATE TABLE v1 (id INTEGER);")]
        )
        .expect("v1"),
        1
    );
    let upgrade = vec![
        Migration::sql(1, "CREATE TABLE v1 (id INTEGER);"),
        Migration::sql(
            2,
            "CREATE TABLE v2 (id INTEGER); INSERT INTO nope VALUES (1);",
        ),
    ];
    assert!(db.migrate("domain", &upgrade).is_err());
    assert_eq!(db.version("domain").expect("version"), 1);
    db.read(|conn| {
        let v2: i64 = conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='v2'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(v2, 0);
        Ok(())
    })
    .expect("v2 absent");
}

#[test]
fn rejects_newer_and_unknown_schema_versions_and_bad_lists() {
    let dir = tempdir().expect("temp");
    let db = Db::open(dir.path().join("versions.sqlite")).expect("open");
    db.migrate("dom", &alpha()).expect("initial");
    db.immediate(|tx| {
        tx.execute("DELETE FROM schema_version WHERE domain='dom'", [])?;
        tx.execute(
            "INSERT INTO schema_version (domain, version) VALUES ('dom', 5)",
            [],
        )?;
        Ok(())
    })
    .expect("bump");
    let error = db.migrate("dom", &alpha()).expect_err("newer");
    assert!(matches!(
        error,
        DbError::SchemaTooNew {
            found: 5,
            supported: 2,
            ..
        }
    ));

    db.immediate(|tx| {
        tx.execute(
            "INSERT INTO schema_version (domain, version) VALUES ('unk', 2)",
            [],
        )?;
        Ok(())
    })
    .expect("unknown seed");
    let gap = vec![
        Migration::sql(1, "CREATE TABLE gap_one (id INTEGER);"),
        Migration::sql(3, "CREATE TABLE gap_three (id INTEGER);"),
    ];
    let error = db.migrate("unk", &gap).expect_err("unknown");
    assert!(matches!(error, DbError::UnknownVersion { found: 2, .. }));

    let dir = tempdir().expect("temp");
    let db = Db::open(dir.path().join("bad.sqlite")).expect("open");
    for bad in [
        vec![Migration::sql(0, "SELECT 1")],
        vec![Migration::sql(2, "SELECT 1"), Migration::sql(2, "SELECT 2")],
        vec![Migration::sql(2, "SELECT 1"), Migration::sql(1, "SELECT 2")],
    ] {
        assert!(matches!(
            db.migrate("bad", &bad),
            Err(DbError::InvalidMigrations(_))
        ));
    }
    assert!(matches!(
        db.migrate("", &alpha()),
        Err(DbError::InvalidMigrations(_))
    ));
}

#[test]
fn immediate_rolls_back_on_error_and_takes_the_write_lock_at_once() {
    let dir = tempdir().expect("temp");
    let path = dir.path().join("immediate.sqlite");
    let db = Db::open(&path).expect("open");
    db.migrate(
        "dom",
        &[Migration::sql(
            1,
            "CREATE TABLE items (id INTEGER PRIMARY KEY);",
        )],
    )
    .expect("migrate");
    let failed = db.immediate(|tx| {
        tx.execute("INSERT INTO items (id) VALUES (1)", [])?;
        Err::<(), DbError>(DbError::InvalidMigrations("rollback".into()))
    });
    assert!(failed.is_err());
    db.read(|conn| {
        let count: i64 = conn.query_row("SELECT COUNT(*) FROM items", [], |row| row.get(0))?;
        assert_eq!(count, 0);
        Ok(())
    })
    .expect("rolled back");

    // A second connection without busy wait must see the write lock held by
    // BEGIN IMMEDIATE before any write happens in the closure.
    let other = Db::open_with(
        &path,
        DbOptions {
            busy_timeout: Duration::from_millis(0),
            foreign_keys: true,
        },
    )
    .expect("other");
    let (locked_tx, locked_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let first = Arc::new(db);
    let worker = {
        let first = Arc::clone(&first);
        std::thread::spawn(move || {
            first
                .immediate(|tx| {
                    locked_tx.send(()).expect("signal lock");
                    release_rx.recv().expect("wait release");
                    tx.execute("INSERT INTO items (id) VALUES (2)", [])?;
                    Ok(())
                })
                .expect("first transaction");
        })
    };
    locked_rx.recv().expect("first holds immediate lock");
    let blocked = other.immediate(|tx| {
        tx.execute("INSERT INTO items (id) VALUES (3)", [])?;
        Ok(())
    });
    assert!(
        matches!(blocked, Err(DbError::Sqlite(_))),
        "another writer must be blocked by BEGIN IMMEDIATE: {blocked:?}"
    );
    release_tx.send(()).expect("release");
    worker.join().expect("worker");
    first
        .read(|conn| {
            let ids: Vec<i64> = conn
                .prepare("SELECT id FROM items ORDER BY id")?
                .query_map([], |row| row.get(0))?
                .collect::<Result<_, _>>()?;
            assert_eq!(ids, vec![2]);
            Ok(())
        })
        .expect("only first wrote");
}

fn parallel_migrations() -> Vec<Migration> {
    vec![
        Migration::sql(
            1,
            "CREATE TABLE shared_items (id INTEGER PRIMARY KEY, note TEXT NOT NULL);",
        ),
        Migration::sql(2, "INSERT INTO shared_items (id, note) VALUES (1, 'once');"),
    ]
}

/// Opens and migrates in two real child processes at the same time.
#[test]
fn two_processes_open_and_migrate_the_same_file_once() {
    if let Ok(path) = std::env::var("WINDAGENT_DB_TEST_CHILD") {
        let db = Db::open(&path).expect("child open");
        db.migrate("shared", &parallel_migrations())
            .expect("child migrate");
        return;
    }
    let dir = tempdir().expect("temp");
    let path = dir.path().join("parallel.sqlite");
    let exe = std::env::current_exe().expect("test binary");
    let mut children = Vec::new();
    for _ in 0..2 {
        let child = std::process::Command::new(&exe)
            .args([
                "--exact",
                "two_processes_open_and_migrate_the_same_file_once",
                "--nocapture",
            ])
            .env("WINDAGENT_DB_TEST_CHILD", &path)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("spawn child test");
        children.push(child);
    }
    for child in children {
        let output = child.wait_with_output().expect("wait child");
        assert!(
            output.status.success(),
            "child failed: {}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let db = Db::open(&path).expect("parent open");
    assert_eq!(db.version("shared").expect("version"), 2);
    db.read(|conn| {
        let rows: i64 =
            conn.query_row("SELECT COUNT(*) FROM shared_items", [], |row| row.get(0))?;
        assert_eq!(rows, 1, "migration must run once across processes");
        Ok(())
    })
    .expect("rows");
}
