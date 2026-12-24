use super::*;

fn schema(store: &WorkStore) -> Vec<(String, String)> {
    store
        .with_conn(|conn| {
            let mut stmt = conn
                .prepare("SELECT name, COALESCE(sql, '') FROM sqlite_master ORDER BY type, name")?;
            let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
        .unwrap()
}

#[test]
fn every_domain_of_work_opens_its_tables_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("work.db");
    let store = WorkStore::open(&path).unwrap();
    for domain in ["run", "schedule", "orchestration", "company", "look_around"] {
        assert_eq!(store.db().version(domain).unwrap(), 1, "{domain}");
    }
    let before = schema(&store);
    drop(store);
    assert_eq!(schema(&WorkStore::open(&path).unwrap()), before);
}
