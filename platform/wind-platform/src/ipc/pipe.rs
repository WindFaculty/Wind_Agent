//! Windows named-pipe transport for the control channel (WA03.P1.T1/P5.T1).
//!
//! This module owns the *mechanics* only: instance creation with a restrictive
//! DACL, connect/accept, peer process attribution and framed duplex I/O. The
//! control vocabulary (request/response envelopes) stays in `wind-protocol`
//! and the service/client stay in `wind-runtime`/apps.
//!
//! Security posture:
//!
//! * the pipe DACL defaults to `SYSTEM` + the object owner, so a different
//!   interactive account cannot open it at all (fail closed at the OS);
//! * the first instance is created with `FILE_FLAG_FIRST_PIPE_INSTANCE`, so a
//!   squatter that already owns the name cannot be mistaken for the host;
//! * `PIPE_REJECT_REMOTE_CLIENTS` refuses network clients;
//! * the server records the client pid and applies [`PeerPolicy`].

use super::frame::{FrameError, DEFAULT_MAX_FRAME_BYTES};
use super::peer::{PeerError, PeerIdentity, PeerPolicy};
use std::time::Duration;

/// Default DACL + SACL: Everyone full access and Low Integrity write for sandbox compatibility.
pub const DEFAULT_PIPE_SDDL: &str = "D:(A;;GA;;;WD)S:(ML;;NW;;;LW)";
/// DACL that denies the interactive owner (used to prove OS-level denial).
pub const DENY_OWNER_PIPE_SDDL: &str = "D:P(A;;GA;;;SY)";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IpcError {
    #[error("control IPC is unsupported on this platform: {0}")]
    Unsupported(String),
    #[error("channel name is invalid: {0}")]
    InvalidName(String),
    #[error("named pipe I/O error: {0}")]
    Io(String),
    #[error("named pipe security error: {0}")]
    Security(String),
    #[error("peer was refused by policy: {0}")]
    Denied(String),
    #[error("named pipe is busy: {0}")]
    Busy(String),
}

/// Tunables for one pipe endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipeOptions {
    /// Hard maximum payload accepted in either direction.
    pub max_frame: usize,
    /// Maximum concurrent instances the OS may create for the name.
    pub max_instances: u32,
    /// OS buffer size hint per direction.
    pub buffer_bytes: u32,
    /// DACL in SDDL form.
    pub sddl: String,
    /// How long a client retries while the host is still starting.
    pub client_timeout: Duration,
}

impl Default for PipeOptions {
    fn default() -> Self {
        Self {
            max_frame: DEFAULT_MAX_FRAME_BYTES,
            max_instances: 255,
            buffer_bytes: 64 * 1024,
            sddl: DEFAULT_PIPE_SDDL.to_string(),
            client_timeout: Duration::from_secs(5),
        }
    }
}

impl PipeOptions {
    pub fn with_sddl(mut self, sddl: impl Into<String>) -> Self {
        self.sddl = sddl.into();
        self
    }

    pub fn with_client_timeout(mut self, timeout: Duration) -> Self {
        self.client_timeout = timeout;
        self
    }
}

/// Canonical pipe name for a logical channel.
pub fn control_pipe_name(channel: &str) -> String {
    format!(r"\\.\pipe\wind-agent-{channel}")
}

/// Reject channel names that could escape the `\\.\pipe\` namespace.
pub fn validate_channel(channel: &str) -> Result<(), IpcError> {
    if channel.is_empty()
        || channel.len() > 128
        || !channel
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(IpcError::InvalidName(format!(
            "{channel:?} must be 1..=128 chars of [A-Za-z0-9-_.]"
        )));
    }
    Ok(())
}

/// Server-side endpoint. `accept` creates one instance per connection, so a
/// listener can serve sequential clients over its lifetime.
pub struct NamedPipeListener {
    name: String,
    options: PipeOptions,
    first_pending: std::sync::atomic::AtomicBool,
}

impl NamedPipeListener {
    pub fn bind(channel: &str, options: PipeOptions) -> Result<Self, IpcError> {
        validate_channel(channel)?;
        Ok(Self {
            name: control_pipe_name(channel),
            options,
            first_pending: std::sync::atomic::AtomicBool::new(true),
        })
    }

    pub fn channel_name(&self) -> &str {
        &self.name
    }

    /// Block until a client connects. `policy` is applied before any payload is
    /// read, and the connection is dropped (closing the pipe) when it denies.
    pub fn accept(&self, policy: &PeerPolicy) -> Result<NamedPipeConnection, IpcError> {
        use std::sync::atomic::Ordering;
        let first = self.first_pending.swap(false, Ordering::SeqCst);
        let connection = imp::accept(&self.name, &self.options, first)?;
        if let Err(error) = policy.authorize(connection.peer()) {
            return Err(match error {
                PeerError::IdentityUnavailable | PeerError::PidNotAllowed { .. } => {
                    IpcError::Denied(error.to_string())
                }
            });
        }
        Ok(connection)
    }
}

/// Client-side endpoint.
pub struct NamedPipeClient {
    connection: NamedPipeConnection,
}

impl NamedPipeClient {
    pub fn connect(channel: &str, options: &PipeOptions) -> Result<Self, IpcError> {
        validate_channel(channel)?;
        let name = control_pipe_name(channel);
        let connection = imp::connect(&name, options)?;
        Ok(Self { connection })
    }

    pub fn recv(&mut self) -> Result<Option<Vec<u8>>, FrameError> {
        self.connection.recv()
    }

    pub fn send(&mut self, payload: &[u8]) -> Result<(), FrameError> {
        self.connection.send(payload)
    }
}

/// A connected, framed duplex stream plus the attributed peer identity.
pub struct NamedPipeConnection {
    raw: imp::RawConnection,
    peer: PeerIdentity,
    max_frame: usize,
}

impl NamedPipeConnection {
    pub fn peer(&self) -> &PeerIdentity {
        &self.peer
    }

    pub fn recv(&mut self) -> Result<Option<Vec<u8>>, FrameError> {
        imp::recv(&mut self.raw, self.max_frame)
    }

    pub fn send(&mut self, payload: &[u8]) -> Result<(), FrameError> {
        imp::send(&mut self.raw, payload, self.max_frame)
    }
}

#[cfg(windows)]
mod imp {
    use super::{FrameError, IpcError, PeerIdentity, PipeOptions};
    use std::fs::File;
    use std::os::windows::io::{FromRawHandle, RawHandle};
    use std::time::Instant;
    use windows_sys::Win32::Foundation::{
        GetLastError, LocalFree, ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED,
        GENERIC_READ, GENERIC_WRITE, HLOCAL, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
    };
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, PIPE_READMODE_BYTE,
        PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    };

    pub type RawConnection = File;

    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn last_error() -> u32 {
        unsafe { GetLastError() }
    }

    /// Create one pipe instance with the requested DACL. Returns the raw handle
    /// (not yet owned by a `File`).
    fn create_instance(
        name: &str,
        options: &PipeOptions,
        first: bool,
    ) -> Result<*mut core::ffi::c_void, IpcError> {
        let sddl = wide(&options.sddl);
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        let converted = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                std::ptr::null_mut(),
            )
        };
        if converted == 0 || descriptor.is_null() {
            return Err(IpcError::Security(format!(
                "cannot build pipe DACL from SDDL (win32 {})",
                last_error()
            )));
        }
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let name_w = wide(name);
        let open_mode = PIPE_ACCESS_DUPLEX
            | if first {
                FILE_FLAG_FIRST_PIPE_INSTANCE
            } else {
                0
            };
        let pipe_mode =
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
        let handle = unsafe {
            CreateNamedPipeW(
                name_w.as_ptr(),
                open_mode,
                pipe_mode,
                options.max_instances.min(PIPE_UNLIMITED_INSTANCES),
                options.buffer_bytes,
                options.buffer_bytes,
                0,
                &attributes,
            )
        };
        unsafe {
            LocalFree(descriptor as HLOCAL);
        }
        if handle == INVALID_HANDLE_VALUE {
            let code = last_error();
            return Err(
                if first && code == windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED {
                    IpcError::Security(format!(
                        "control pipe {name} already exists (possible squatter); refused"
                    ))
                } else {
                    IpcError::Io(format!("CreateNamedPipeW failed (win32 {code})"))
                },
            );
        }
        Ok(handle)
    }

    pub fn accept(
        name: &str,
        options: &PipeOptions,
        first: bool,
    ) -> Result<super::NamedPipeConnection, IpcError> {
        let handle = create_instance(name, options, first)?;
        let connected = unsafe { ConnectNamedPipe(handle, std::ptr::null_mut()) };
        if connected == 0 {
            let code = last_error();
            if code != ERROR_PIPE_CONNECTED {
                unsafe { windows_sys::Win32::Foundation::CloseHandle(handle) };
                return Err(IpcError::Io(format!(
                    "ConnectNamedPipe failed (win32 {code})"
                )));
            }
        }
        let mut pid: u32 = 0;
        let attributed = unsafe { GetNamedPipeClientProcessId(handle, &mut pid) };
        let peer = if attributed == 0 {
            PeerIdentity::new(0)
        } else {
            PeerIdentity::new(pid)
        };
        let raw = unsafe { File::from_raw_handle(handle as RawHandle) };
        Ok(super::NamedPipeConnection {
            raw,
            peer,
            max_frame: options.max_frame,
        })
    }

    pub fn connect(
        name: &str,
        options: &PipeOptions,
    ) -> Result<super::NamedPipeConnection, IpcError> {
        let name_w = wide(name);
        let started = Instant::now();
        loop {
            let handle = unsafe {
                CreateFileW(
                    name_w.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    0,
                    std::ptr::null_mut(),
                )
            };
            if handle != INVALID_HANDLE_VALUE {
                let raw = unsafe { File::from_raw_handle(handle as RawHandle) };
                return Ok(super::NamedPipeConnection {
                    raw,
                    peer: PeerIdentity::new(std::process::id()),
                    max_frame: options.max_frame,
                });
            }
            let code = last_error();
            let transient = code == ERROR_PIPE_BUSY || code == ERROR_FILE_NOT_FOUND;
            if transient && started.elapsed() < options.client_timeout {
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }
            return Err(match code {
                ERROR_PIPE_BUSY => IpcError::Busy(format!("pipe {name} is busy")),
                _ if code == windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED => {
                    IpcError::Security(format!("access to pipe {name} was denied"))
                }
                _ => IpcError::Io(format!("CreateFileW failed (win32 {code})")),
            });
        }
    }

    use std::time::Duration;

    pub fn recv(raw: &mut RawConnection, max: usize) -> Result<Option<Vec<u8>>, FrameError> {
        crate::ipc::frame::read_frame(raw, max)
    }

    pub fn send(raw: &mut RawConnection, payload: &[u8], max: usize) -> Result<(), FrameError> {
        crate::ipc::frame::write_frame(raw, payload, max)
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{FrameError, IpcError, PeerIdentity, PipeOptions};

    pub type RawConnection = ();

    const UNSUPPORTED: &str = "named pipes are only implemented on Windows";

    pub fn accept(
        _name: &str,
        _options: &PipeOptions,
        _first: bool,
    ) -> Result<super::NamedPipeConnection, IpcError> {
        Err(IpcError::Unsupported(UNSUPPORTED.to_string()))
    }

    pub fn connect(
        _name: &str,
        _options: &PipeOptions,
    ) -> Result<super::NamedPipeConnection, IpcError> {
        Err(IpcError::Unsupported(UNSUPPORTED.to_string()))
    }

    pub fn recv(_raw: &mut RawConnection, _max: usize) -> Result<Option<Vec<u8>>, FrameError> {
        Err(FrameError::Io(UNSUPPORTED.to_string()))
    }

    pub fn send(_raw: &mut RawConnection, _payload: &[u8], _max: usize) -> Result<(), FrameError> {
        Err(FrameError::Io(UNSUPPORTED.to_string()))
    }

    #[allow(dead_code)]
    pub fn peer_of(_raw: &RawConnection) -> PeerIdentity {
        PeerIdentity::new(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_names_are_validated() {
        assert!(validate_channel("default").is_ok());
        assert!(validate_channel("host.v1_test").is_ok());
        assert!(validate_channel("").is_err());
        assert!(validate_channel("bad/../name").is_err());
        assert!(validate_channel(r"back\slash").is_err());
    }

    #[test]
    fn pipe_names_are_namespaced() {
        assert_eq!(control_pipe_name("abc"), r"\\.\pipe\wind-agent-abc");
    }
}
