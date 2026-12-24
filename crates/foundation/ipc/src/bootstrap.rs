//! Startup line passed to a child process on stdin.
//!
//! It carries the named pipe and the one-time handshake token together as one
//! JSON line. The token is never written to logs, command lines or the
//! environment, and its `Debug` output is redacted.

use std::fmt;
use std::io::{BufRead, Read, Write};

use serde::{Deserialize, Serialize};

use crate::error::IpcError;

/// One bootstrap line may not exceed this many bytes.
pub const MAX_BOOTSTRAP_LINE_BYTES: usize = 4096;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bootstrap {
    pub pipe_name: String,
    pub token: String,
}

impl Bootstrap {
    pub fn new(pipe_name: impl Into<String>, token: impl Into<String>) -> Self {
        Self {
            pipe_name: pipe_name.into(),
            token: token.into(),
        }
    }

    /// Writes one JSON line (with newline) and flushes it.
    pub fn write(&self, writer: &mut impl Write) -> Result<(), IpcError> {
        if self.pipe_name.is_empty() || self.token.is_empty() {
            return Err(IpcError::InvalidMessage(
                "bootstrap needs a pipe name and a token".into(),
            ));
        }
        let line = serde_json::to_string(self)?;
        writer.write_all(line.as_bytes())?;
        writer.write_all(b"\n")?;
        writer.flush()?;
        Ok(())
    }

    /// Reads one JSON line. Errors never contain the line or the token.
    pub fn read(reader: &mut impl BufRead) -> Result<Self, IpcError> {
        let mut line = String::new();
        let mut limited = (&mut *reader).take((MAX_BOOTSTRAP_LINE_BYTES + 1) as u64);
        let read = limited.read_line(&mut line)?;
        if read == 0 {
            return Err(IpcError::Closed);
        }
        if line.len() > MAX_BOOTSTRAP_LINE_BYTES {
            return Err(IpcError::InvalidMessage(
                "bootstrap line is too long".into(),
            ));
        }
        let parsed: Bootstrap = serde_json::from_str(line.trim_end_matches(['\r', '\n']))
            .map_err(|_| IpcError::InvalidMessage("bootstrap line is not valid JSON".into()))?;
        if parsed.pipe_name.is_empty() || parsed.token.is_empty() {
            return Err(IpcError::InvalidMessage(
                "bootstrap line is missing the pipe name or token".into(),
            ));
        }
        Ok(parsed)
    }
}

impl fmt::Debug for Bootstrap {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Bootstrap")
            .field("pipe_name", &self.pipe_name)
            .field("token", &"<redacted>")
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bootstrap_roundtrips_as_one_json_line_and_hides_token_in_debug() {
        let bootstrap = Bootstrap::new(r"\\.\pipe\windagent-test", "secret-token-value");
        let mut bytes = Vec::new();
        bootstrap.write(&mut bytes).expect("write");
        assert_eq!(bytes.iter().filter(|byte| **byte == b'\n').count(), 1);
        let parsed = Bootstrap::read(&mut bytes.as_slice()).expect("read");
        assert_eq!(parsed, bootstrap);
        let debug = format!("{bootstrap:?}");
        assert!(debug.contains("windagent-test"));
        assert!(!debug.contains("secret-token-value"), "{debug}");
    }

    #[test]
    fn invalid_or_oversized_bootstrap_is_rejected_without_echoing_it() {
        let error = Bootstrap::read(&mut "not json secret-token\n".as_bytes()).expect_err("bad");
        assert!(matches!(error, IpcError::InvalidMessage(_)));
        assert!(!error.to_string().contains("secret-token"));

        let huge = "x".repeat(MAX_BOOTSTRAP_LINE_BYTES + 10);
        let error = Bootstrap::read(&mut huge.as_bytes()).expect_err("huge");
        assert!(matches!(error, IpcError::InvalidMessage(_)));
        assert!(!error.to_string().contains(&huge));
    }
}
