use crate::protocol::{CuaError, DaemonRequest, DaemonResponse};

pub trait DriverTransport: Send + Sync {
    fn exchange(&self, request: &DaemonRequest) -> Result<DaemonResponse, CuaError>;
}

/// Local named-pipe transport for a host-owned Cua Driver daemon. The caller
/// must provide the exact pipe owned by that daemon, after peer verification.
#[derive(Debug, Clone)]
pub struct NamedPipeTransport {
    path: String,
    expected_pid: u32,
}

impl NamedPipeTransport {
    pub fn new(path: impl Into<String>, expected_pid: u32) -> Result<Self, CuaError> {
        let path = path.into();
        let name = path.strip_prefix(r"\\.\pipe\").unwrap_or_default();
        if name.is_empty()
            || matches!(name, "." | "..")
            || expected_pid == 0
            || path.len() > 256
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        {
            return Err(CuaError::TransportUnavailable(
                "invalid local pipe path".to_string(),
            ));
        }
        Ok(Self { path, expected_pid })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_a_single_local_pipe_name() {
        assert!(NamedPipeTransport::new(r"\\.\pipe\wind-cua-driver", 42).is_ok());
        assert!(NamedPipeTransport::new(r"\\server\pipe\wind-cua-driver", 42).is_err());
        assert!(NamedPipeTransport::new(r"\\.\pipe\nested\driver", 42).is_err());
        assert!(NamedPipeTransport::new(r"\\.\pipe\", 42).is_err());
        assert!(NamedPipeTransport::new(r"\\.\pipe\..", 42).is_err());
        assert!(NamedPipeTransport::new(r"\\.\pipe\wind-cua-driver", 0).is_err());
    }
}

#[cfg(windows)]
impl DriverTransport for NamedPipeTransport {
    fn exchange(&self, request: &DaemonRequest) -> Result<DaemonResponse, CuaError> {
        use std::io::{BufRead, BufReader, Write};
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::Pipes::GetNamedPipeServerProcessId;
        let mut pipe = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&self.path)
            .map_err(|error| CuaError::TransportUnavailable(error.to_string()))?;
        let mut server_pid = 0;
        let verified =
            unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle() as _, &mut server_pid) };
        if verified == 0 || server_pid != self.expected_pid {
            return Err(CuaError::TransportUnavailable(
                "named-pipe server process does not match host-owned Driver".to_string(),
            ));
        }
        let mut line =
            serde_json::to_vec(request).map_err(|error| CuaError::Protocol(error.to_string()))?;
        line.push(b'\n');
        pipe.write_all(&line)
            .map_err(|error| CuaError::TransportUnavailable(error.to_string()))?;
        pipe.flush()
            .map_err(|error| CuaError::TransportUnavailable(error.to_string()))?;
        let mut response = Vec::new();
        let mut reader = BufReader::new(pipe);
        loop {
            let chunk = reader
                .fill_buf()
                .map_err(|error| CuaError::TransportUnavailable(error.to_string()))?;
            if chunk.is_empty() {
                return Err(CuaError::Protocol("response frame is missing".to_string()));
            }
            let count = chunk
                .iter()
                .position(|byte| *byte == b'\n')
                .map_or(chunk.len(), |index| index + 1);
            if response.len() + count > 16 * 1024 * 1024 {
                return Err(CuaError::Protocol(
                    "response frame exceeds 16 MiB".to_string(),
                ));
            }
            response.extend_from_slice(&chunk[..count]);
            reader.consume(count);
            if response.last() == Some(&b'\n') {
                break;
            }
        }
        let response: DaemonResponse = serde_json::from_slice(&response)
            .map_err(|error| CuaError::Protocol(error.to_string()))?;
        if request.method == "metadata"
            && response
                .result
                .as_ref()
                .and_then(|value| value.get("pid"))
                .and_then(serde_json::Value::as_u64)
                != Some(u64::from(self.expected_pid))
        {
            return Err(CuaError::Protocol(
                "Driver metadata PID differs from the host-owned process".to_string(),
            ));
        }
        Ok(response)
    }
}

#[cfg(not(windows))]
impl DriverTransport for NamedPipeTransport {
    fn exchange(&self, _request: &DaemonRequest) -> Result<DaemonResponse, CuaError> {
        Err(CuaError::TransportUnavailable(
            "Windows named pipes are unavailable".to_string(),
        ))
    }
}
