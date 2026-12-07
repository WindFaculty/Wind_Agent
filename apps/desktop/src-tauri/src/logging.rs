use std::{
    fs::OpenOptions,
    io::{self, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};
use tracing_subscriber::{
    Layer, filter::filter_fn, fmt::MakeWriter, layer::SubscriberExt, util::SubscriberInitExt,
};
use windagent_protocol::redaction::redact_secrets;

const MAX_LOG_BYTES: u64 = 256 * 1024;
const MAX_EVENT_BYTES: usize = 2048;

struct LogFile(PathBuf);

struct LogEvent<'a> {
    path: &'a Path,
    bytes: Vec<u8>,
    oversized: bool,
}

impl<'a> MakeWriter<'a> for LogFile {
    type Writer = LogEvent<'a>;

    fn make_writer(&'a self) -> Self::Writer {
        LogEvent {
            path: &self.0,
            bytes: Vec::new(),
            oversized: false,
        }
    }
}

impl Write for LogEvent<'_> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        if !self.oversized && self.bytes.len() + buffer.len() <= MAX_EVENT_BYTES {
            self.bytes.extend_from_slice(buffer);
        } else {
            self.oversized = true;
        }
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for LogEvent<'_> {
    fn drop(&mut self) {
        if !self.oversized && !self.bytes.is_empty() {
            let raw = String::from_utf8_lossy(&self.bytes);
            let (clean, _) = redact_secrets(&raw);
            let _ = append(self.path, clean.as_bytes());
        }
    }
}

fn append(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .read(true)
        .truncate(false)
        .open(path)?;
    file.lock()?;
    if file.metadata()?.len() + bytes.len() as u64 > MAX_LOG_BYTES {
        file.set_len(0)?;
    }
    file.seek(SeekFrom::End(0))?;
    file.write_all(bytes)
}

pub fn initialize(directory: &Path, dev: bool) -> Result<(), Box<dyn std::error::Error>> {
    let level = if dev {
        tracing::Level::DEBUG
    } else {
        tracing::Level::INFO
    };
    let writer = tracing_subscriber::fmt::layer()
        .json()
        .with_target(false)
        .with_writer(LogFile(directory.join("windagent.jsonl")))
        .with_filter(filter_fn(move |metadata| {
            (metadata.target() == "windagent_desktop"
                || metadata.target().starts_with("windagent_desktop::"))
                && metadata.level() <= &level
        }));
    tracing_subscriber::registry()
        .with(writer)
        .try_init()
        .map_err(|error| io::Error::other(error.to_string()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_cursor_resets_at_the_size_limit() {
        let path = std::env::temp_dir().join(format!("windagent-{}.jsonl", uuid::Uuid::new_v4()));
        let near_limit = vec![b'x'; MAX_LOG_BYTES as usize - 2];
        append(&path, &near_limit).unwrap();
        append(&path, b"a\n").unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().len(), MAX_LOG_BYTES);
        append(&path, b"b\n").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"b\n");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn log_redacts_secrets_before_writing() {
        let path =
            std::env::temp_dir().join(format!("windagent-redact-{}.jsonl", uuid::Uuid::new_v4()));
        {
            let mut event = LogEvent {
                path: &path,
                bytes: Vec::new(),
                oversized: false,
            };
            event
                .write_all(
                    b"{\"msg\":\"Authorization: Bearer super_secret_token sk-live-1234567890\"}\n",
                )
                .unwrap();
        }
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(!written.contains("super_secret_token"));
        assert!(!written.contains("sk-live-1234567890"));
        assert!(written.contains("[REDACTED]"));
        std::fs::remove_file(path).unwrap();
    }
}
