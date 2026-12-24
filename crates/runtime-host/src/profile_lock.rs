//! One host per profile. Two hosts on the same data would each take the other's
//! running work for work that a crash left behind, and run it again.

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::Path;
use std::time::Duration;

const FILE_NAME: &str = "host.lock";
/// How long a new host waits for the previous one. The desktop gives a host 3 s
/// to stop and kills it within one more, so a reloaded page never fails here.
pub const WAIT: Duration = Duration::from_secs(10);
const RETRY: Duration = Duration::from_millis(50);

/// Held for the life of the process; Windows releases it however the process
/// ends.
#[must_use]
pub struct ProfileLock {
    _file: File,
}

impl ProfileLock {
    /// Takes the lock of the profile in `data_dir`. `ResourceBusy` when another
    /// host still holds it after `wait`.
    pub async fn acquire(data_dir: &Path, wait: Duration) -> io::Result<Self> {
        std::fs::create_dir_all(data_dir)?;
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(data_dir.join(FILE_NAME))?;
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Self { _file: file }),
                Err(TryLockError::Error(error)) => return Err(error),
                Err(TryLockError::WouldBlock) if tokio::time::Instant::now() >= deadline => {
                    return Err(io::Error::new(
                        io::ErrorKind::ResourceBusy,
                        "another WindAgent host is using this profile",
                    ));
                }
                Err(TryLockError::WouldBlock) => tokio::time::sleep(RETRY).await,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_second_host_waits_for_the_first() {
        let dir = tempfile::tempdir().unwrap();
        let first = ProfileLock::acquire(dir.path(), Duration::ZERO)
            .await
            .unwrap();
        let refused = ProfileLock::acquire(dir.path(), Duration::from_millis(100)).await;
        assert_eq!(
            refused.err().map(|error| error.kind()),
            Some(io::ErrorKind::ResourceBusy)
        );
        let release = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            drop(first);
        };
        let (second, ()) = tokio::join!(ProfileLock::acquire(dir.path(), WAIT), release);
        assert!(second.is_ok());
    }
}
