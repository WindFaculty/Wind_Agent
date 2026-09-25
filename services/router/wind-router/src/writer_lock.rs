use std::path::Path;

use rusqlite::Connection;

use crate::persistence::StoreError;

pub(crate) fn acquire(path: &Path) -> Result<Connection, StoreError> {
    let mut lock_path = path.as_os_str().to_os_string();
    lock_path.push(".writer.lock");
    let connection = Connection::open(lock_path)?;
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS router_writer_lock (id INTEGER PRIMARY KEY);\
         BEGIN EXCLUSIVE;",
    )?;
    Ok(connection)
}
