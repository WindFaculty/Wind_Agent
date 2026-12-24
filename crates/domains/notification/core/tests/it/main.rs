use std::collections::HashSet;
use std::sync::Arc;

use windagent_notification::{
    Change, Error, Level, ListQuery, MAX_NOTIFICATIONS, NewNotification, Notification,
    NotificationStore, RETENTION_MS, Settings, Target,
};

fn open() -> (tempfile::TempDir, NotificationStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = NotificationStore::open(db(dir.path().join("notifications.db"))).unwrap();
    (dir, store)
}

fn add(store: &NotificationStore, level: Level, title: &str, now_ms: u64) -> Notification {
    match store
        .add(
            NewNotification::new(level, title),
            &Settings::default(),
            now_ms,
        )
        .unwrap()
        .unwrap()
    {
        Change::Added(notification) | Change::Updated(notification) => notification,
    }
}

fn all(store: &NotificationStore) -> Vec<Notification> {
    let mut items = Vec::new();
    let mut cursor = None;
    loop {
        let page = store
            .list(&ListQuery {
                cursor: cursor.take(),
                limit: Some(200),
                ..ListQuery::default()
            })
            .unwrap();
        items.extend(page.items);
        match page.next_cursor {
            Some(next) => cursor = Some(next),
            None => return items,
        }
    }
}

fn titles(items: &[Notification]) -> Vec<&str> {
    items.iter().map(|item| item.title.as_str()).collect()
}

#[test]
fn a_key_updates_the_same_notification_in_place() {
    let (_dir, store) = open();
    let mut first = NewNotification::new(Level::Warning, "Mất kết nối");
    first.key = Some("provider:openrouter".into());
    first.body = Some("Đang thử lại".into());
    let added = store
        .add(first, &Settings::default(), 1_000)
        .unwrap()
        .unwrap();
    let Change::Added(added) = added else {
        panic!("first add must be new");
    };
    assert_eq!(added.notification_id, "ntf_000001");
    assert_eq!(added.created_ms, 1_000);
    assert!(!added.read && !added.resolved);

    let id = added.notification_id.clone();
    store.mark_read(std::slice::from_ref(&id)).unwrap();
    assert!(store.resolve_key("provider:openrouter").unwrap().is_some());

    let mut second = NewNotification::new(Level::Error, "Vẫn mất kết nối");
    second.key = Some("provider:openrouter".into());
    second.workspace_id = Some("ws_1".into());
    second.target = Some(Target::Provider {
        provider_id: "openrouter".into(),
    });
    let updated = store
        .add(second, &Settings::default(), 5_000)
        .unwrap()
        .unwrap();
    let Change::Updated(updated) = updated else {
        panic!("same key must update");
    };
    assert_eq!(updated.notification_id, id);
    assert_eq!(updated.level, Level::Error);
    assert_eq!(updated.title, "Vẫn mất kết nối");
    assert_eq!(updated.workspace_id.as_deref(), Some("ws_1"));
    assert_eq!(
        updated.target,
        Some(Target::Provider {
            provider_id: "openrouter".into()
        })
    );
    assert_eq!(updated.created_ms, 5_000);
    assert!(!updated.read && !updated.resolved);
    assert_eq!(all(&store), [updated]);

    let unkeyed = add(&store, Level::Info, "Không có khóa", 6_000);
    let other = add(&store, Level::Info, "Không có khóa", 6_001);
    assert_ne!(unkeyed.notification_id, other.notification_id);
    assert_eq!(all(&store).len(), 3);
}

#[test]
fn pages_are_newest_first_and_stay_put_when_news_arrive() {
    let (_dir, store) = open();
    add(&store, Level::Info, "a", 100);
    add(&store, Level::Info, "b", 200);
    add(&store, Level::Info, "c", 200);
    add(&store, Level::Info, "d", 300);
    add(&store, Level::Info, "e", 400);

    let page = |cursor: Option<&str>, limit: Option<u32>| {
        store
            .list(&ListQuery {
                only_unread: false,
                cursor: cursor.map(str::to_owned),
                limit,
            })
            .unwrap()
    };
    let first = page(None, Some(2));
    assert_eq!(titles(&first.items), ["e", "d"]);
    assert_eq!(first.next_cursor.as_deref(), Some("300|ntf_000004"));
    assert_eq!(first.unread_count, 5);

    let f = add(&store, Level::Info, "f", 500);
    let second = page(first.next_cursor.as_deref(), Some(2));
    assert_eq!(titles(&second.items), ["b", "c"]);
    assert_eq!(second.next_cursor.as_deref(), Some("200|ntf_000003"));
    let third = page(second.next_cursor.as_deref(), Some(2));
    assert_eq!(titles(&third.items), ["a"]);
    assert_eq!(third.next_cursor, None);

    assert_eq!(
        titles(&page(None, Some(10)).items),
        ["f", "e", "d", "b", "c", "a"]
    );
    assert!(
        store
            .mark_read(std::slice::from_ref(&f.notification_id))
            .unwrap()
            .changed[0]
            .read
    );
    let unread = store
        .list(&ListQuery {
            only_unread: true,
            ..ListQuery::default()
        })
        .unwrap();
    assert_eq!(titles(&unread.items), ["e", "d", "b", "c", "a"]);
    assert_eq!(unread.unread_count, 5);

    assert!(matches!(
        store.list(&ListQuery {
            cursor: Some("không có".into()),
            ..ListQuery::default()
        }),
        Err(Error::InvalidCursor)
    ));
    assert!(matches!(
        store.list(&ListQuery {
            limit: Some(0),
            ..ListQuery::default()
        }),
        Err(Error::InvalidLimit)
    ));
}

#[test]
fn the_page_limit_is_capped() {
    let (_dir, store) = open();
    for index in 0..205 {
        add(&store, Level::Info, &format!("n-{index}"), 10_000 + index);
    }
    let page = store
        .list(&ListQuery {
            limit: Some(1_000),
            ..ListQuery::default()
        })
        .unwrap();
    assert_eq!(page.items.len(), 200);
    assert_eq!(page.items[0].title, "n-204");
    assert_eq!(page.next_cursor.as_deref(), Some("10005|ntf_000006"));
}

#[test]
fn read_marks_one_many_or_all_and_skips_unknown() {
    let (_dir, store) = open();
    let a = add(&store, Level::Info, "a", 100);
    let b = add(&store, Level::Info, "b", 200);
    let c = add(&store, Level::Info, "c", 300);
    assert_eq!(store.unread_count().unwrap(), 3);

    let one = store
        .mark_read(std::slice::from_ref(&b.notification_id))
        .unwrap();
    assert_eq!(titles(&one.changed), ["b"]);
    assert!(one.changed[0].read);
    assert_eq!(one.unread_count, 2);

    let again = store
        .mark_read(&[b.notification_id.clone(), "ntf_999999".into()])
        .unwrap();
    assert!(again.changed.is_empty());
    assert_eq!(again.unread_count, 2);

    let many = store
        .mark_read(&[
            c.notification_id.clone(),
            a.notification_id.clone(),
            c.notification_id.clone(),
        ])
        .unwrap();
    assert_eq!(titles(&many.changed), ["c", "a"]);
    assert_eq!(many.unread_count, 0);

    add(&store, Level::Info, "d", 400);
    add(&store, Level::Info, "e", 500);
    let all = store.mark_all_read().unwrap();
    assert_eq!(titles(&all.changed), ["e", "d"]);
    assert!(all.changed.iter().all(|item| item.read));
    assert_eq!(all.unread_count, 0);
    assert!(store.mark_all_read().unwrap().changed.is_empty());
    assert!(
        store
            .list(&ListQuery {
                only_unread: true,
                ..ListQuery::default()
            })
            .unwrap()
            .items
            .is_empty()
    );
    assert_eq!(store.unread_count().unwrap(), 0);
}

#[test]
fn the_settings_filter_new_notifications_by_level() {
    let (_dir, store) = open();
    let settings = Settings {
        needs_decision: false,
        failed: true,
        done: false,
    };
    let ignored = store
        .add(
            NewNotification::new(Level::ActionNeeded, "Cần duyệt"),
            &settings,
            100,
        )
        .unwrap();
    assert_eq!(ignored, None);
    assert!(
        store
            .add(
                NewNotification::new(Level::Error, "Lượt chạy lỗi"),
                &settings,
                100
            )
            .unwrap()
            .is_some()
    );
    assert_eq!(
        store
            .add(
                NewNotification::new(Level::Success, "Xong rồi"),
                &settings,
                100
            )
            .unwrap(),
        None
    );
    assert!(
        store
            .add(
                NewNotification::new(Level::Info, "Tin thường"),
                &settings,
                100
            )
            .unwrap()
            .is_some()
    );
    assert!(
        store
            .add(
                NewNotification::new(Level::Warning, "Cảnh báo"),
                &settings,
                100
            )
            .unwrap()
            .is_some()
    );
    assert_eq!(
        titles(&all(&store)),
        ["Lượt chạy lỗi", "Tin thường", "Cảnh báo"]
    );

    let mut kept = NewNotification::new(Level::Warning, "Đã có");
    kept.key = Some("k".into());
    store.add(kept, &Settings::default(), 200).unwrap().unwrap();
    let mut replaced = NewNotification::new(Level::Error, "Bị tắt");
    replaced.key = Some("k".into());
    let filtered = Settings {
        needs_decision: true,
        failed: false,
        done: true,
    };
    assert_eq!(store.add(replaced, &filtered, 300).unwrap(), None);
    let current = all(&store).into_iter().find(|item| item.title == "Đã có");
    assert!(current.is_some());
}

#[test]
fn storage_keeps_at_most_five_hundred_and_thirty_days() {
    let (_dir, store) = open();
    for index in 0..505 {
        add(
            &store,
            Level::Info,
            &format!("n-{index}"),
            1_000_000 + index * 1_000,
        );
    }
    let items = all(&store);
    assert_eq!(items.len(), MAX_NOTIFICATIONS);
    assert_eq!(items.first().unwrap().title, "n-504");
    assert_eq!(items.last().unwrap().title, "n-5");

    let (_dir2, store) = open();
    add(&store, Level::Info, "old", 1_000_000);
    add(&store, Level::Info, "new", 1_000_000 + RETENTION_MS + 1);
    assert_eq!(titles(&all(&store)), ["new"]);

    let (_dir3, store) = open();
    add(&store, Level::Info, "edge", 1_000_000);
    add(&store, Level::Info, "fresh", 1_000_000 + RETENTION_MS);
    assert_eq!(titles(&all(&store)), ["fresh", "edge"]);
}

#[test]
fn resolving_returns_what_changed() {
    let (_dir, store) = open();
    let approval = Target::Approval {
        approval_id: "apr_1".into(),
        session_id: None,
    };
    let mut k1 = NewNotification::new(Level::ActionNeeded, "Duyệt một");
    k1.key = Some("approval:apr_1".into());
    k1.target = Some(approval.clone());
    let k1 = store.add(k1, &Settings::default(), 100).unwrap().unwrap();
    let mut k2 = NewNotification::new(Level::ActionNeeded, "Duyệt hai");
    k2.key = Some("approval:apr_2".into());
    k2.target = Some(approval.clone());
    let k2 = store.add(k2, &Settings::default(), 200).unwrap().unwrap();
    let mut session = NewNotification::new(Level::ActionNeeded, "Phiên");
    session.key = Some("session:ses_1".into());
    session.target = Some(Target::Session {
        session_id: "ses_1".into(),
    });
    let session = store
        .add(session, &Settings::default(), 300)
        .unwrap()
        .unwrap();

    let changed = store.resolve_target(&approval).unwrap();
    let ids: Vec<_> = changed
        .iter()
        .map(|item| item.notification_id.as_str())
        .collect();
    let first = match k1 {
        Change::Added(item) | Change::Updated(item) => item.notification_id,
    };
    let second = match k2 {
        Change::Added(item) | Change::Updated(item) => item.notification_id,
    };
    assert_eq!(ids, [second.as_str(), first.as_str()]);
    assert!(changed.iter().all(|item| item.resolved && !item.read));
    assert!(store.resolve_target(&approval).unwrap().is_empty());

    let keyed = store.resolve_key("session:ses_1").unwrap().unwrap();
    assert!(keyed.resolved);
    let session_id = match session {
        Change::Added(item) | Change::Updated(item) => item.notification_id,
    };
    assert_eq!(keyed.notification_id, session_id);
    assert_eq!(store.resolve_key("session:ses_1").unwrap(), None);
    assert_eq!(store.resolve_key("missing").unwrap(), None);

    let all = all(&store);
    assert_eq!(all.len(), 3);
    assert!(all.iter().all(|item| item.resolved));
}

#[test]
fn the_store_is_shared_between_threads_and_reopens() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notifications.db");
    {
        let store = NotificationStore::open(db(&path)).unwrap();
        add(&store, Level::Info, "first", 100);
    }
    let store = Arc::new(NotificationStore::open(db(&path)).unwrap());
    assert_eq!(all(&store).len(), 1);
    add(&store, Level::Info, "second", 200);
    assert!(
        all(&store)
            .iter()
            .any(|item| item.notification_id == "ntf_000002")
    );

    let threads: Vec<_> = (0..4)
        .map(|thread| {
            let store = Arc::clone(&store);
            std::thread::spawn(move || {
                for index in 0..25 {
                    add(
                        &store,
                        Level::Info,
                        &format!("t{thread}-{index}"),
                        10_000 + index,
                    );
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    let items = all(&store);
    assert_eq!(items.len(), 102);
    let ids: HashSet<_> = items
        .iter()
        .map(|item| item.notification_id.clone())
        .collect();
    assert_eq!(ids.len(), 102);
    assert_eq!(store.unread_count().unwrap(), 102);
}

#[test]
fn a_cause_is_reported_once_until_it_is_resolved() {
    let (_dir, store) = open();
    let settings = Settings::default();
    let new = |title: &str| NewNotification {
        key: Some("approval:1".to_owned()),
        ..NewNotification::new(Level::ActionNeeded, title)
    };
    assert!(store.add_once(new("một"), &settings, 1).unwrap().is_some());
    assert!(store.add_once(new("hai"), &settings, 2).unwrap().is_none());
    assert_eq!(all(&store)[0].title, "một");
    add(&store, Level::Info, "không khóa", 3);
    assert_eq!(store.unresolved_keys("approval:").unwrap(), ["approval:1"]);
    assert!(store.unresolved_keys("run:").unwrap().is_empty());

    store.resolve_key("approval:1").unwrap();
    assert!(store.unresolved_keys("approval:").unwrap().is_empty());
    let again = store.add_once(new("ba"), &settings, 4).unwrap();
    assert!(matches!(again, Some(Change::Updated(changed)) if changed.title == "ba"));
}

fn db(path: impl AsRef<std::path::Path>) -> Arc<windagent_db::Db> {
    Arc::new(windagent_db::Db::open(path).expect("open the database"))
}
