use std::fmt::Write as _;
use std::sync::Arc;
use std::time::Instant;

use windagent_note::{
    Anchor, Error, LineAnchor, LineRange, ListQuery, NewNote, Note, NoteStore, TextQuote, locate,
};

fn open() -> (tempfile::TempDir, NoteStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = NoteStore::open(db(dir.path().join("notes.db"))).unwrap();
    (dir, store)
}

fn line_range(start_line: u64, end_line: u64) -> LineRange {
    LineRange {
        start_line,
        end_line,
    }
}

fn line_anchor(text: &str, start_line: u64, end_line: u64) -> Anchor {
    Anchor::Line(LineAnchor::capture(text, line_range(start_line, end_line)))
}

fn quote_anchor(exact: &str) -> Anchor {
    Anchor::Quote(TextQuote {
        exact: exact.into(),
        ..TextQuote::default()
    })
}

fn new_note(path: &str, anchor: Anchor, body: &str) -> NewNote {
    NewNote {
        workspace_id: "ws_1".into(),
        change_id: None,
        path: path.into(),
        anchor,
        body: body.into(),
    }
}

fn list(
    store: &NoteStore,
    workspace_id: &str,
    path: Option<&str>,
    change_id: Option<&str>,
) -> Vec<Note> {
    store
        .list(&ListQuery {
            workspace_id: workspace_id.into(),
            path: path.map(str::to_owned),
            change_id: change_id.map(str::to_owned),
        })
        .unwrap()
}

#[test]
fn notes_are_added_updated_resolved_and_deleted() {
    let (_dir, store) = open();
    let text = "fn main() {\n    println!();\n}\n";
    let added = store
        .add(
            new_note("src/a.rs", line_anchor(text, 2, 2), "Kiểm tra"),
            100,
        )
        .unwrap();
    assert_eq!(added.note_id, "note_000001");
    assert_eq!(added.revision, 1);
    assert_eq!((added.created_ms, added.updated_ms), (100, 100));
    assert!(!added.resolved && !added.outdated);
    assert_eq!(added.change_id, None);

    let updated = store
        .update(&added.note_id, Some(1), Some("Sửa lại".into()), None, 200)
        .unwrap();
    assert_eq!(updated.body, "Sửa lại");
    assert_eq!(updated.revision, 2);
    assert_eq!((updated.created_ms, updated.updated_ms), (100, 200));

    assert!(matches!(
        store.update(&added.note_id, Some(1), Some("x".into()), None, 250),
        Err(Error::Conflict {
            expected: 1,
            actual: 2
        })
    ));
    let unchanged = store
        .update(&added.note_id, Some(2), None, None, 250)
        .unwrap();
    assert_eq!(unchanged, updated);

    let replaced = store
        .update(
            &added.note_id,
            None,
            None,
            Some(quote_anchor("println!")),
            300,
        )
        .unwrap();
    assert_eq!(replaced.revision, 3);
    assert_eq!(replaced.updated_ms, 300);
    assert_eq!(replaced.anchor, quote_anchor("println!"));
    assert_eq!(replaced.body, "Sửa lại");

    let resolved = store.resolve(&added.note_id, Some(3), true, 400).unwrap();
    assert!(resolved.resolved);
    assert_eq!(resolved.revision, 4);
    let again = store.resolve(&added.note_id, Some(4), true, 500).unwrap();
    assert_eq!(again, resolved);
    let reopened = store.resolve(&added.note_id, Some(4), false, 600).unwrap();
    assert!(!reopened.resolved);
    assert_eq!(reopened.revision, 5);

    assert!(matches!(
        store.delete(&added.note_id, Some(4)),
        Err(Error::Conflict {
            expected: 4,
            actual: 5
        })
    ));
    let deleted = store.delete(&added.note_id, Some(5)).unwrap();
    assert_eq!(deleted, reopened);
    assert!(list(&store, "ws_1", None, None).is_empty());
    assert!(matches!(
        store.delete(&added.note_id, None),
        Err(Error::NotFound)
    ));
    assert!(matches!(
        store.update(&added.note_id, None, Some("x".into()), None, 700),
        Err(Error::NotFound)
    ));
    assert!(matches!(
        store.resolve(&added.note_id, None, true, 700),
        Err(Error::NotFound)
    ));
    assert!(matches!(
        store.relocate(&added.note_id, text, 700),
        Err(Error::NotFound)
    ));
}

#[test]
fn list_filters_by_workspace_path_and_change() {
    let (_dir, store) = open();
    let text = "a\nb\nc\n";
    let anchor = || line_anchor(text, 1, 1);
    let mut first = new_note("a.rs", anchor(), "một");
    store.add(first.clone(), 100).unwrap();
    first.path = "b.rs".into();
    first.change_id = Some("chg_1".into());
    store.add(first.clone(), 200).unwrap();
    first.path = "a.rs".into();
    first.change_id = Some("chg_2".into());
    store.add(first.clone(), 300).unwrap();
    first.workspace_id = "ws_2".into();
    first.change_id = None;
    store.add(first, 400).unwrap();

    assert_eq!(list(&store, "ws_1", None, None).len(), 3);
    assert_eq!(list(&store, "ws_1", Some("a.rs"), None).len(), 2);
    assert_eq!(list(&store, "ws_1", None, Some("chg_1")).len(), 1);
    assert_eq!(list(&store, "ws_1", Some("a.rs"), Some("chg_2")).len(), 1);
    assert_eq!(list(&store, "ws_1", Some("a.rs"), Some("chg_1")).len(), 0);
    let ws2 = list(&store, "ws_2", None, None);
    assert_eq!(ws2.len(), 1);
    assert_eq!(ws2[0].note_id, "note_000004");
    let ordered: Vec<_> = list(&store, "ws_1", None, None)
        .into_iter()
        .map(|note| note.note_id)
        .collect();
    assert_eq!(ordered, ["note_000001", "note_000002", "note_000003"]);
}

#[test]
fn relocate_moves_line_anchors_and_marks_lost_quotes_outdated() {
    let (_dir, store) = open();
    let original = "một\nhai\nba\nbốn\nnăm\n";
    let line_note = store
        .add(new_note("a.txt", line_anchor(original, 3, 3), "ba"), 100)
        .unwrap();
    let quote_note = store
        .add(new_note("a.txt", quote_anchor("hai"), "hai"), 100)
        .unwrap();

    let same = store.relocate(&line_note.note_id, original, 200).unwrap();
    assert!(!same.changed);
    assert!(!same.note.outdated);
    assert_eq!(same.note.revision, 1);

    let modified = "không\nmột\nhai\nba\nbốn\nnăm\n";
    let moved = store.relocate(&line_note.note_id, modified, 300).unwrap();
    assert!(moved.changed);
    assert!(!moved.note.outdated);
    assert_eq!(moved.note.revision, 2);
    assert_eq!(moved.note.updated_ms, 300);
    let Anchor::Line(line) = &moved.note.anchor else {
        panic!("line anchor expected");
    };
    assert_eq!(line.range, line_range(4, 4));
    assert_eq!(line.lines, ["ba"]);
    assert_eq!(line.before, ["không", "một", "hai"]);
    assert_eq!(line.after, ["bốn", "năm"]);
    let again = store.relocate(&line_note.note_id, modified, 350).unwrap();
    assert!(!again.changed);
    assert_eq!(again.note.revision, 2);
    assert_eq!(again.note.updated_ms, 300);

    let quote_same = store.relocate(&quote_note.note_id, modified, 300).unwrap();
    assert!(!quote_same.changed);
    assert!(!quote_same.note.outdated);
    assert_eq!(quote_same.note.revision, 1);

    let lost_text = "không\nmột\nba\nbốn\nnăm\n";
    let lost = store.relocate(&quote_note.note_id, lost_text, 400).unwrap();
    assert!(lost.changed);
    assert!(lost.note.outdated);
    assert_eq!(lost.note.revision, 2);
    assert_eq!(lost.note.updated_ms, 400);
    assert_eq!(lost.note.anchor, quote_anchor("hai"));
    let still = store.relocate(&quote_note.note_id, lost_text, 500).unwrap();
    assert!(!still.changed);
    assert!(still.note.outdated);
    assert_eq!(still.note.revision, 2);
    assert_eq!(still.note.updated_ms, 400);

    let back = store.relocate(&quote_note.note_id, modified, 600).unwrap();
    assert!(back.changed);
    assert!(!back.note.outdated);
    assert_eq!(back.note.revision, 3);
    assert_eq!(back.note.updated_ms, 600);

    let lost_again = store.relocate(&quote_note.note_id, lost_text, 700).unwrap();
    assert!(lost_again.note.outdated);
    let reanchored = store
        .update(
            &quote_note.note_id,
            Some(lost_again.note.revision),
            None,
            Some(quote_anchor("ba")),
            800,
        )
        .unwrap();
    assert!(!reanchored.outdated);
    assert_eq!(reanchored.revision, lost_again.note.revision + 1);
}

#[test]
fn the_store_survives_reopening_and_threads() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notes.db");
    {
        let store = NoteStore::open(db(&path)).unwrap();
        store
            .add(new_note("a.rs", quote_anchor("một hai ba"), "đầu"), 100)
            .unwrap();
    }
    let store = Arc::new(NoteStore::open(db(&path)).unwrap());
    assert_eq!(list(&store, "ws_1", None, None).len(), 1);
    let second = store
        .add(new_note("a.rs", quote_anchor("bốn năm sáu"), "tiếp"), 200)
        .unwrap();
    assert_eq!(second.note_id, "note_000002");

    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<NoteStore>();

    let threads: Vec<_> = (0..4)
        .map(|thread| {
            let store = Arc::clone(&store);
            std::thread::spawn(move || {
                for index in 0..15 {
                    store
                        .add(
                            new_note(
                                &format!("t{thread}-{index}.rs"),
                                quote_anchor("đoạn văn cần tìm"),
                                "ghi chú",
                            ),
                            10_000 + index,
                        )
                        .unwrap();
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    let notes = list(&store, "ws_1", None, None);
    assert_eq!(notes.len(), 62);
    let ids: std::collections::HashSet<_> = notes.iter().map(|note| note.note_id.clone()).collect();
    assert_eq!(ids.len(), 62);
    assert!(notes.iter().all(|note| note.revision == 1));
}

fn large_file() -> String {
    let mut text = String::with_capacity(1_100_000);
    let mut line = 0;
    while text.len() < 1_048_576 {
        line += 1;
        if line == 10_000 {
            writeln!(
                text,
                "Dòng thứ {line}: mốc đặc biệt của tệp lớn nằm ở giữa."
            )
            .unwrap();
        } else {
            writeln!(text, "Dòng thứ {line}: nội dung mẫu cho tệp lớn.").unwrap();
        }
    }
    text
}

#[test]
fn a_one_megabyte_file_is_located_quickly() {
    let text = large_file();
    assert!(text.len() >= 1_048_576);
    let before = &text[..text.find("Dòng thứ 10000:").unwrap()];
    let line = before.bytes().filter(|&byte| byte == b'\n').count() as u64 + 1;
    assert_eq!(line, 10_000);

    let exact = Anchor::Quote(TextQuote {
        exact: "mốc đặc biệt của tệp lớn nằm ở giữa".into(),
        prefix: Some("Dòng thứ 10000: ".into()),
        suffix: Some(".".into()),
        selector: None,
    });
    let approximate = quote_anchor("mốc đặc biệt của tệp nhỏ nằm ở giữa");
    let line_anchor = Anchor::Line(LineAnchor::capture(&text, line_range(line, line)));

    let started = Instant::now();
    let found = locate(&text, &exact).unwrap();
    let exact_time = started.elapsed();
    assert_eq!(found.range, line_range(line, line));
    assert!(!found.moved);

    let started = Instant::now();
    let found = locate(&text, &approximate).unwrap();
    let approximate_time = started.elapsed();
    assert_eq!(found.range, line_range(line, line));
    assert!(found.moved);

    let started = Instant::now();
    let found = locate(&text, &line_anchor).unwrap();
    let line_time = started.elapsed();
    assert_eq!(found.range, line_range(line, line));
    assert!(!found.moved);

    eprintln!(
        "locate 1 MB: exact {exact_time:?}, approximate {approximate_time:?}, line {line_time:?}"
    );
    if !cfg!(debug_assertions) {
        for elapsed in [exact_time, approximate_time, line_time] {
            assert!(elapsed.as_millis() < 50, "locate took {elapsed:?}");
        }
    }
}

fn db(path: impl AsRef<std::path::Path>) -> Arc<windagent_db::Db> {
    Arc::new(windagent_db::Db::open(path).expect("open the database"))
}
