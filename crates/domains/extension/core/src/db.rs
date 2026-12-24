//! The domain's own SQLite file (`extension.sqlite`) and its schema.

use std::path::Path;

use windagent_db::{Db, DbError, Migration};

const MIGRATIONS: &[Migration] = &[Migration::sql(
    1,
    "
CREATE TABLE skill_versions (
    name TEXT NOT NULL,
    version TEXT NOT NULL,
    body TEXT NOT NULL,
    note TEXT NOT NULL,
    created_ms INTEGER NOT NULL,
    PRIMARY KEY (name, version)
);
CREATE INDEX skill_versions_name_created ON skill_versions(name, created_ms);
CREATE TABLE skill_heads (
    name TEXT PRIMARY KEY,
    version TEXT NOT NULL,
    updated_ms INTEGER NOT NULL
);
CREATE TABLE skill_bindings (
    employee_id TEXT NOT NULL,
    skill TEXT NOT NULL,
    version TEXT NOT NULL,
    override_reason TEXT NOT NULL,
    PRIMARY KEY (employee_id, skill)
);
",
)];

pub(crate) struct Store(pub(crate) Db);

impl Store {
    pub(crate) fn open(path: &Path) -> Result<Self, DbError> {
        let db = Db::open(path)?;
        db.migrate("extension", MIGRATIONS)?;
        Ok(Self(db))
    }
}
