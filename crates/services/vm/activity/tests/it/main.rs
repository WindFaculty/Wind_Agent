use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use windagent_vm_activity::{
    Activity, ActivityStore, Category, Error, FrameStore, Kind, MAX_FRAME_BYTES, MAX_ITEMS,
    NewActivity, Query, StoreOptions,
};

#[derive(Default)]
struct Frames {
    inner: Mutex<FramesInner>,
}

#[derive(Default)]
struct FramesInner {
    next: u64,
    stored: HashMap<String, usize>,
    puts: usize,
    removed: Vec<String>,
    fail: bool,
}

impl Frames {
    fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn fail_puts(&self) {
        self.inner.lock().unwrap().fail = true;
    }

    fn stored(&self) -> Vec<String> {
        let mut ids: Vec<_> = self.inner.lock().unwrap().stored.keys().cloned().collect();
        ids.sort();
        ids
    }

    fn removed(&self) -> Vec<String> {
        self.inner.lock().unwrap().removed.clone()
    }

    fn puts(&self) -> usize {
        self.inner.lock().unwrap().puts
    }
}

impl FrameStore for Frames {
    fn put(&self, bytes: &[u8]) -> std::io::Result<String> {
        let mut inner = self.inner.lock().unwrap();
        inner.puts += 1;
        if inner.fail {
            return Err(std::io::Error::other("hết chỗ"));
        }
        inner.next += 1;
        let id = format!("blob_{}", inner.next);
        inner.stored.insert(id.clone(), bytes.len());
        Ok(id)
    }

    fn remove(&self, id: &str) {
        let mut inner = self.inner.lock().unwrap();
        inner.removed.push(id.to_owned());
        inner.stored.remove(id);
    }
}

struct Opened {
    dir: tempfile::TempDir,
    frames: Arc<Frames>,
    store: ActivityStore,
}

fn open() -> Opened {
    open_with(StoreOptions::default())
}

fn open_with(options: StoreOptions) -> Opened {
    let dir = tempfile::tempdir().unwrap();
    let frames = Frames::new();
    let store =
        ActivityStore::open_with(db(dir.path().join("activity.db")), frames.clone(), options)
            .unwrap();
    Opened { dir, frames, store }
}

fn activity(at_ms: u64, kind: Kind) -> NewActivity {
    NewActivity {
        at_ms,
        kind,
        session_id: "ses_1".into(),
        worker: Some("An".into()),
        summary: format!("việc {at_ms}"),
        text: None,
        x: None,
        y: None,
        screen_width: None,
        screen_height: None,
        ok: None,
        tool_call_id: None,
        exec_id: None,
        exit_code: None,
    }
}

fn ids(items: &[Activity]) -> Vec<&str> {
    items.iter().map(|item| item.activity_id.as_str()).collect()
}

fn names(items: &[Activity]) -> Vec<&str> {
    items.iter().map(|item| item.summary.as_str()).collect()
}

#[test]
fn activities_are_newest_first_and_filtered() {
    let opened = open();
    let store = &opened.store;
    let mut click = activity(100, Kind::Click);
    click.x = Some(10);
    click.y = Some(20);
    click.screen_width = Some(1920);
    click.screen_height = Some(1080);
    click.worker = Some("An".into());
    let a1 = store.add("vm1", click, None).unwrap();
    let mut command = activity(200, Kind::Command);
    command.session_id = "ses_2".into();
    command.worker = Some("Bình".into());
    command.text = Some("ls -la".into());
    command.exec_id = Some("exe_1".into());
    command.exit_code = Some(7);
    let a2 = store.add("vm1", command, None).unwrap();
    assert_eq!(a2.exit_code, Some(7));
    let mut typed = activity(200, Kind::Type { secret: false });
    typed.text = Some("xin chào".into());
    let a3 = store.add("vm1", typed, None).unwrap();
    let a4 = store
        .add("vm1", activity(300, Kind::Observe), None)
        .unwrap();
    let mut second_command = activity(400, Kind::Command);
    second_command.session_id = "ses_2".into();
    second_command.worker = Some("Bình".into());
    second_command.text = Some("pwd".into());
    let a5 = store.add("vm1", second_command, None).unwrap();
    store.add("vm2", activity(500, Kind::Click), None).unwrap();

    assert_eq!(a1.activity_id, "act_000001");
    assert_eq!(a1.x, Some(10));
    assert_eq!(a1.y, Some(20));
    assert_eq!(a1.screen_width, Some(1920));
    assert_eq!(a1.screen_height, Some(1080));
    assert_eq!(a2.text.as_deref(), Some("ls -la"));
    assert_eq!(a2.exec_id.as_deref(), Some("exe_1"));
    assert_eq!(a3.kind, Kind::Type { secret: false });
    assert_eq!(a3.text.as_deref(), Some("xin chào"));

    let all = store.list("vm1", &Query::default()).unwrap().items;
    assert_eq!(
        ids(&all),
        [
            a5.activity_id.as_str(),
            a4.activity_id.as_str(),
            a2.activity_id.as_str(),
            a3.activity_id.as_str(),
            a1.activity_id.as_str()
        ]
    );
    assert_eq!(
        store.list("vm2", &Query::default()).unwrap().items[0].summary,
        "việc 500"
    );

    let query = |edit: &dyn Fn(&mut Query)| {
        let mut query = Query::default();
        edit(&mut query);
        store.list("vm1", &query).unwrap().items
    };
    let by_session = query(&|q| q.session_id = Some("ses_1".into()));
    assert_eq!(
        ids(&by_session),
        [
            a4.activity_id.as_str(),
            a3.activity_id.as_str(),
            a1.activity_id.as_str()
        ]
    );
    let by_worker = query(&|q| q.worker = Some("Bình".into()));
    assert_eq!(
        ids(&by_worker),
        [a5.activity_id.as_str(), a2.activity_id.as_str()]
    );
    let gui = query(&|q| q.category = Some(Category::Gui));
    assert_eq!(
        ids(&gui),
        [
            a4.activity_id.as_str(),
            a3.activity_id.as_str(),
            a1.activity_id.as_str()
        ]
    );
    let commands = query(&|q| q.category = Some(Category::Command));
    assert_eq!(
        ids(&commands),
        [a5.activity_id.as_str(), a2.activity_id.as_str()]
    );
    let window = query(&|q| {
        q.from_ms = Some(200);
        q.to_ms = Some(300);
    });
    assert_eq!(
        ids(&window),
        [
            a4.activity_id.as_str(),
            a2.activity_id.as_str(),
            a3.activity_id.as_str()
        ]
    );
    let after = query(&|q| q.from_ms = Some(201));
    assert_eq!(
        ids(&after),
        [a5.activity_id.as_str(), a4.activity_id.as_str()]
    );
    let both = query(&|q| {
        q.session_id = Some("ses_1".into());
        q.category = Some(Category::Gui);
        q.from_ms = Some(200);
    });
    assert_eq!(
        ids(&both),
        [a4.activity_id.as_str(), a3.activity_id.as_str()]
    );
    let none = query(&|q| {
        q.session_id = Some("ses_1".into());
        q.worker = Some("Bình".into());
    });
    assert!(none.is_empty());

    let first = store
        .list(
            "vm1",
            &Query {
                limit: Some(2),
                ..Query::default()
            },
        )
        .unwrap();
    assert_eq!(
        ids(&first.items),
        [a5.activity_id.as_str(), a4.activity_id.as_str()]
    );
    let cursor = first.next_cursor.clone().unwrap();
    assert_eq!(cursor, format!("300|{}", a4.activity_id));
    let a6 = store
        .add("vm1", activity(600, Kind::FocusWindow), None)
        .unwrap();
    let second = store
        .list(
            "vm1",
            &Query {
                cursor: Some(cursor),
                limit: Some(2),
                ..Query::default()
            },
        )
        .unwrap();
    assert_eq!(
        ids(&second.items),
        [a2.activity_id.as_str(), a3.activity_id.as_str()]
    );
    let third = store
        .list(
            "vm1",
            &Query {
                cursor: second.next_cursor,
                limit: Some(2),
                ..Query::default()
            },
        )
        .unwrap();
    assert_eq!(ids(&third.items), [a1.activity_id.as_str()]);
    assert_eq!(third.next_cursor, None);
    assert_eq!(
        names(&store.list("vm1", &Query::default()).unwrap().items)[0],
        "việc 600"
    );
    assert_eq!(a6.summary, "việc 600");

    assert!(matches!(
        store.list(
            "vm1",
            &Query {
                cursor: Some("không có".into()),
                ..Query::default()
            }
        ),
        Err(Error::InvalidCursor)
    ));
    assert!(matches!(
        store.list(
            "vm1",
            &Query {
                limit: Some(0),
                ..Query::default()
            }
        ),
        Err(Error::InvalidLimit)
    ));
}

#[test]
fn secret_typed_text_keeps_only_its_length() {
    let opened = open();
    let store = &opened.store;
    let secret = "hunter2-bí-mật";
    let mut typed = activity(100, Kind::Type { secret: true });
    typed.text = Some(secret.into());
    typed.summary = "Gõ vào ô mật khẩu".into();
    let added = store.add("vm1", typed, None).unwrap();
    assert_eq!(added.text, None);
    assert_eq!(added.text_len, Some(secret.chars().count() as u32));
    let listed = store.list("vm1", &Query::default()).unwrap().items;
    assert_eq!(listed, [added]);

    let mut visible = activity(200, Kind::Type { secret: false });
    visible.text = Some("xin chào".into());
    let shown = store.add("vm1", visible, None).unwrap();
    assert_eq!(shown.text.as_deref(), Some("xin chào"));
    assert_eq!(shown.text_len, None);

    let mut empty = activity(300, Kind::Type { secret: true });
    empty.text = None;
    let blank = store.add("vm1", empty, None).unwrap();
    assert_eq!(blank.text, None);
    assert_eq!(blank.text_len, None);

    let secret_value = "mật-khẩu-đặt-42";
    let mut set = activity(400, Kind::SetValue { secret: true });
    set.text = Some(secret_value.into());
    set.summary = "Đặt giá trị ô mật khẩu".into();
    let hidden = store.add("vm1", set, None).unwrap();
    assert_eq!(hidden.kind, Kind::SetValue { secret: true });
    assert_eq!(hidden.text, None);
    assert_eq!(hidden.text_len, Some(secret_value.chars().count() as u32));

    let mut visible_set = activity(500, Kind::SetValue { secret: false });
    visible_set.text = Some("giá trị".into());
    let shown_set = store.add("vm1", visible_set, None).unwrap();
    assert_eq!(shown_set.text.as_deref(), Some("giá trị"));
    assert_eq!(shown_set.text_len, None);

    let listed = store.list("vm1", &Query::default()).unwrap().items;
    assert!(listed.contains(&hidden));
    assert!(listed.contains(&shown_set));

    let path = opened.dir.path().join("activity.db");
    let bytes = std::fs::read(&path).unwrap();
    for secret in [secret.as_bytes(), secret_value.as_bytes()] {
        assert!(
            !bytes.windows(secret.len()).any(|window| window == secret),
            "the secret must not appear in the database file"
        );
    }
}

#[test]
fn frames_are_kept_under_the_byte_limit_and_dropped_first() {
    let opened = open_with(StoreOptions {
        max_items: 10,
        max_frame_bytes: 10,
    });
    let store = &opened.store;
    let frames = &opened.frames;
    let a1 = store
        .add("vm1", activity(100, Kind::Screenshot), Some(b"123456"))
        .unwrap();
    assert_eq!(a1.frame.as_deref(), Some("blob_1"));
    assert_eq!(frames.stored(), ["blob_1"]);
    assert_eq!(frames.puts(), 1);

    let a2 = store
        .add("vm1", activity(200, Kind::Screenshot), Some(b"12345"))
        .unwrap();
    assert_eq!(a2.frame.as_deref(), Some("blob_2"));
    assert_eq!(frames.removed(), ["blob_1"]);
    assert_eq!(frames.stored(), ["blob_2"]);
    let items = store.list("vm1", &Query::default()).unwrap().items;
    assert_eq!(
        ids(&items),
        [a2.activity_id.as_str(), a1.activity_id.as_str()]
    );
    assert_eq!(items[1].frame, None, "the entry stays without its frame");
    assert_eq!(items[0].frame.as_deref(), Some("blob_2"));

    let other = store
        .add("vm2", activity(250, Kind::Screenshot), Some(b"12345678"))
        .unwrap();
    assert_eq!(other.frame.as_deref(), Some("blob_3"));
    assert_eq!(frames.stored(), ["blob_2", "blob_3"]);

    let a4 = store
        .add(
            "vm1",
            activity(400, Kind::Screenshot),
            Some(b"123456789012"),
        )
        .unwrap();
    assert_eq!(a4.frame, None, "a frame over the limit cannot stay");
    assert_eq!(frames.removed(), ["blob_1", "blob_2", "blob_4"]);
    assert_eq!(frames.stored(), ["blob_3"]);
    let items = store.list("vm1", &Query::default()).unwrap().items;
    assert_eq!(
        ids(&items),
        [
            a4.activity_id.as_str(),
            a2.activity_id.as_str(),
            a1.activity_id.as_str()
        ]
    );
    assert!(items.iter().all(|item| item.frame.is_none()));
    assert_eq!(
        store.list("vm2", &Query::default()).unwrap().items[0]
            .frame
            .as_deref(),
        Some("blob_3")
    );
}

#[test]
fn entries_over_the_item_limit_go_oldest_first() {
    let opened = open_with(StoreOptions {
        max_items: 2,
        max_frame_bytes: 1000,
    });
    let store = &opened.store;
    let frames = &opened.frames;
    let mut events = store.subscribe();
    let a1 = store
        .add("vm1", activity(100, Kind::Click), Some(b"abcd"))
        .unwrap();
    let a2 = store.add("vm1", activity(200, Kind::Click), None).unwrap();
    let a3 = store
        .add("vm1", activity(300, Kind::Click), Some(b"abcd"))
        .unwrap();
    let items = store.list("vm1", &Query::default()).unwrap().items;
    assert_eq!(
        ids(&items),
        [a3.activity_id.as_str(), a2.activity_id.as_str()]
    );
    assert_eq!(frames.removed(), [a1.frame.clone().unwrap()]);
    assert_eq!(frames.stored(), ["blob_2"]);
    assert_eq!(events.try_recv().unwrap(), ("vm1".to_owned(), a1));
    assert_eq!(events.try_recv().unwrap(), ("vm1".to_owned(), a2));
    assert_eq!(events.try_recv().unwrap(), ("vm1".to_owned(), a3));
    assert!(events.try_recv().is_err());
}

#[test]
fn the_default_limits_are_two_thousand_entries_and_two_hundred_megabytes() {
    assert_eq!(MAX_ITEMS, 2_000);
    assert_eq!(MAX_FRAME_BYTES, 200 * 1024 * 1024);
    assert_eq!(
        StoreOptions::default(),
        StoreOptions {
            max_items: 2_000,
            max_frame_bytes: 200 * 1024 * 1024
        }
    );
    assert_eq!(Kind::Command.category(), Category::Command);
    for kind in [
        Kind::Click,
        Kind::DoubleClick,
        Kind::RightClick,
        Kind::Type { secret: true },
        Kind::PressKey,
        Kind::Hotkey,
        Kind::Scroll,
        Kind::SetValue { secret: false },
        Kind::LaunchApp,
        Kind::FocusWindow,
        Kind::Observe,
        Kind::Screenshot,
    ] {
        assert_eq!(kind.category(), Category::Gui);
    }
}

#[test]
fn a_failing_frame_store_leaves_no_entry() {
    let opened = open();
    let store = &opened.store;
    let frames = &opened.frames;
    frames.fail_puts();
    let error = store
        .add("vm1", activity(100, Kind::Screenshot), Some(b"frame"))
        .unwrap_err();
    assert!(matches!(error, Error::Io(_)));
    assert!(
        store
            .list("vm1", &Query::default())
            .unwrap()
            .items
            .is_empty()
    );
    assert!(frames.removed().is_empty());
}

#[test]
fn subscribers_get_each_new_activity_with_its_machine() {
    let opened = open();
    let store = &opened.store;
    let mut first = store.subscribe();
    let mut second = store.subscribe();
    let added = store.add("vm1", activity(100, Kind::Click), None).unwrap();
    let other = store
        .add("vm2", activity(200, Kind::Command), None)
        .unwrap();
    assert_eq!(first.try_recv().unwrap(), ("vm1".to_owned(), added.clone()));
    assert_eq!(second.try_recv().unwrap(), ("vm1".to_owned(), added));
    assert_eq!(first.try_recv().unwrap(), ("vm2".to_owned(), other.clone()));
    assert_eq!(second.try_recv().unwrap(), ("vm2".to_owned(), other));
}

#[test]
fn the_store_survives_reopening_and_threads() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("activity.db");
    let frames = Frames::new();
    {
        let store = ActivityStore::open(db(&path), frames.clone()).unwrap();
        store.add("vm1", activity(100, Kind::Click), None).unwrap();
    }
    let store = Arc::new(ActivityStore::open(db(&path), frames.clone()).unwrap());
    assert_eq!(store.list("vm1", &Query::default()).unwrap().items.len(), 1);
    let second = store.add("vm1", activity(200, Kind::Click), None).unwrap();
    assert_eq!(second.activity_id, "act_000002");

    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<ActivityStore>();

    let threads: Vec<_> = (0..3)
        .map(|thread| {
            let store = Arc::clone(&store);
            std::thread::spawn(move || {
                for index in 0..10 {
                    let mut item = activity(10_000 + index, Kind::PressKey);
                    item.summary = format!("t{thread}-{index}");
                    store.add(&format!("vm{}", thread + 2), item, None).unwrap();
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    let mut ids_seen = HashSet::new();
    let mut total = 0;
    for vm in ["vm1", "vm2", "vm3", "vm4"] {
        for item in store.list(vm, &Query::default()).unwrap().items {
            assert!(ids_seen.insert(item.activity_id));
            total += 1;
        }
    }
    assert_eq!(total, 32);
    assert_eq!(ids_seen.len(), 32);
    assert_eq!(frames.puts(), 0);
}

fn db(path: impl AsRef<std::path::Path>) -> Arc<windagent_db::Db> {
    Arc::new(windagent_db::Db::open(path).expect("open the database"))
}
