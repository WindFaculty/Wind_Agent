//! How a host finds a service that lives on without it.
//!
//! Such a service listens itself and leaves a file in the profile folder that
//! says where. The file holds the handshake token: like the pipe, it is for the
//! current account only.

use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use windagent_ipc::Bootstrap;

#[derive(Serialize, Deserialize)]
pub(crate) struct Door {
    pub pid: u32,
    /// When that process began: the number alone may be another's by now.
    pub began: Option<u64>,
    pub pipe: Bootstrap,
}

impl Door {
    pub(crate) fn read(path: &Path) -> Option<Self> {
        serde_json::from_slice(&std::fs::read(path).ok()?).ok()
    }

    /// A reader sees the whole file or the one before it.
    pub(crate) fn write(&self, path: &Path) -> io::Result<()> {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let new = path.with_extension(format!("{}.tmp", self.pid));
        std::fs::write(&new, serde_json::to_vec(self)?)?;
        // Someone who reads the old file at this moment does not make it fail.
        windagent_platform::fs::move_file(&new, path, true).map_err(|error| {
            let _ = std::fs::remove_file(&new);
            io::Error::other(error.to_string())
        })
    }

    /// Removes the file unless another process has written it since.
    pub(crate) fn remove(path: &Path, pid: u32) {
        if Self::read(path).is_some_and(|door| door.pid == pid) {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Where the service writes why it ended: it has no stderr.
fn log(door: &Path) -> PathBuf {
    door.with_extension("log")
}

pub(crate) fn clear_log(door: &Path) {
    let _ = std::fs::remove_file(log(door));
}

pub(crate) fn write_log(door: &Path, line: &str) {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log(door));
    if let Ok(mut file) = file {
        let _ = writeln!(file, "{line}");
    }
}

pub(crate) fn read_log(door: &Path) -> String {
    std::fs::read_to_string(log(door)).unwrap_or_default()
}

/// The value of `--door`, which the host adds to the arguments.
pub(crate) fn door_argument() -> Option<PathBuf> {
    let mut args = std::env::args_os();
    args.find(|arg| arg == "--door")?;
    args.next().map(PathBuf::from)
}
