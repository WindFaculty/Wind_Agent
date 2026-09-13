//! Session reader implementation over the durable session repository.

use std::sync::Arc;
use wind_agent::ports::session_reader::{SessionReader, SessionSnapshot};
use wind_domain::{RuntimeError, SessionId};
use wind_storage::{SessionRepository, Storage};

pub struct StorageSessionReader {
    storage: Arc<Storage>,
}

impl StorageSessionReader {
    pub fn new(storage: Arc<Storage>) -> Self {
        Self { storage }
    }
}

impl SessionReader for StorageSessionReader {
    fn session(&self, session_id: &SessionId) -> Result<Option<SessionSnapshot>, RuntimeError> {
        let session = session_id.clone();
        let row = self
            .storage
            .read(move |conn| SessionRepository.get(conn, &session))
            .map_err(|error| error.to_runtime("corr_agent"))?;
        Ok(row.map(|row| SessionSnapshot {
            session_id: row.session_id,
            state: row.state,
        }))
    }
}
