//! Windows named-pipe transport.
//!
//! Each listener creates its first pipe instance with
//! `FILE_FLAG_FIRST_PIPE_INSTANCE` so an existing process cannot squat the
//! name, rejects remote clients, and protects the pipe DACL with a single ACE
//! for the current user SID. A spare instance is created before a connection
//! is handed out, so there is no moment when another process can create the
//! next instance.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr;
use std::sync::Mutex;

use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeServer, ServerOptions};
use tokio::sync::mpsc;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use crate::{Bootstrap, Connection, Incoming, IpcError};

/// A listener for one protected named pipe name.
pub struct PipeListener {
    name: String,
    token: String,
    build_id: String,
    sddl: String,
    instances: Mutex<VecDeque<NamedPipeServer>>,
}

impl PipeListener {
    /// Creates a listener with a random pipe name and a new random token.
    pub fn bind(build_id: impl Into<String>) -> Result<Self, IpcError> {
        let name = format!(r"\\.\pipe\windagent-ipc-{}", crate::new_token()?);
        let token = crate::new_token()?;
        Self::bind_named(&name, build_id, token)
    }

    /// Creates a listener with an explicit name and token (tests and
    /// deterministic launchers). The name's first instance must not exist.
    pub fn bind_named(
        name: &str,
        build_id: impl Into<String>,
        token: impl Into<String>,
    ) -> Result<Self, IpcError> {
        let build_id = build_id.into();
        let token = token.into();
        if name.trim().is_empty() {
            return Err(IpcError::InvalidMessage(
                "pipe name must not be empty".into(),
            ));
        }
        if token.is_empty() {
            return Err(IpcError::InvalidMessage(
                "bootstrap token must not be empty".into(),
            ));
        }
        let sddl = current_user_sddl()?;
        let first = create_instance(name, true, &sddl)?;
        let spare = create_instance(name, false, &sddl)?;
        let mut instances = VecDeque::new();
        instances.push_back(first);
        instances.push_back(spare);
        Ok(Self {
            name: name.to_owned(),
            token,
            build_id,
            sddl,
            instances: Mutex::new(instances),
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// The one-time handshake token; write it only into a child's stdin
    /// [`Bootstrap`] line, never to logs, arguments or the environment.
    pub fn token(&self) -> &str {
        &self.token
    }

    /// The JSON line to pass to the child process on stdin.
    pub fn bootstrap(&self) -> Bootstrap {
        Bootstrap::new(self.name.clone(), self.token.clone())
    }

    /// Waits for one client and completes the handshake. A rejected client is
    /// closed; the listener keeps a prepared instance for the next call.
    pub async fn accept(
        &self,
    ) -> Result<(Connection, mpsc::UnboundedReceiver<Incoming>), IpcError> {
        let current = {
            let mut instances = self.instances.lock().map_err(|_| IpcError::Poisoned)?;
            let current = instances.pop_front().ok_or(IpcError::Closed)?;
            if instances.is_empty() {
                // Prepare the next instance before this one is handed out.
                let next = create_instance(&self.name, false, &self.sddl)?;
                instances.push_back(next);
            }
            current
        };
        current.connect().await.map_err(IpcError::Io)?;
        Connection::server(current, &self.build_id, &self.token).await
    }
}

/// Client side of the named pipe transport.
pub struct PipeClient;

impl PipeClient {
    /// Connects to `name` and runs the client handshake.
    pub async fn connect(
        name: &str,
        build_id: &str,
        token: &str,
    ) -> Result<(Connection, mpsc::UnboundedReceiver<Incoming>), IpcError> {
        let client = ClientOptions::new().open(name).map_err(IpcError::Io)?;
        Connection::client(client, build_id, token).await
    }

    /// Connects using the pipe name and token from a [`Bootstrap`] line.
    pub async fn connect_bootstrap(
        bootstrap: &Bootstrap,
        build_id: &str,
    ) -> Result<(Connection, mpsc::UnboundedReceiver<Incoming>), IpcError> {
        Self::connect(&bootstrap.pipe_name, build_id, &bootstrap.token).await
    }
}

fn current_user_sddl() -> Result<String, IpcError> {
    // SAFETY: every pointer below is a valid local buffer or out-parameter for
    // the duration of its Win32 call; the token handle is closed on all paths.
    unsafe {
        let mut token: HANDLE = ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(IpcError::Io(std::io::Error::last_os_error()));
        }
        let result = (|| {
            let mut needed = 0u32;
            let _ = GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut needed);
            if needed == 0 {
                return Err(IpcError::Io(std::io::Error::last_os_error()));
            }
            let words = (needed as usize).div_ceil(size_of::<usize>());
            let mut buffer = vec![0usize; words.max(1)];
            if GetTokenInformation(
                token,
                TokenUser,
                buffer.as_mut_ptr().cast::<c_void>(),
                needed,
                &mut needed,
            ) == 0
            {
                return Err(IpcError::Io(std::io::Error::last_os_error()));
            }
            let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
            let mut sid_string: *mut u16 = ptr::null_mut();
            if ConvertSidToStringSidW(user.User.Sid, &mut sid_string) == 0 {
                return Err(IpcError::Io(std::io::Error::last_os_error()));
            }
            let mut length = 0usize;
            while *sid_string.add(length) != 0 {
                length += 1;
            }
            let sid = String::from_utf16_lossy(std::slice::from_raw_parts(sid_string, length));
            LocalFree(sid_string as _);
            Ok(format!("D:P(A;;GA;;;{sid})"))
        })();
        CloseHandle(token);
        result
    }
}

fn create_instance(name: &str, first: bool, sddl: &str) -> Result<NamedPipeServer, IpcError> {
    let wide: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();
    let mut descriptor = ptr::null_mut();
    // SAFETY: `wide` is a NUL-terminated UTF-16 string and `descriptor` is a
    // valid out-pointer; the descriptor is freed after the pipe is created.
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            wide.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(IpcError::Io(std::io::Error::last_os_error()));
    }
    let mut attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    let mut options = ServerOptions::new();
    options
        .first_pipe_instance(first)
        .reject_remote_clients(true);
    // SAFETY: `attributes` points to the valid security descriptor above for
    // the duration of the call.
    let result = unsafe {
        options.create_with_security_attributes_raw(
            name,
            &mut attributes as *mut SECURITY_ATTRIBUTES as *mut c_void,
        )
    };
    // SAFETY: `descriptor` was allocated by the conversion API above.
    unsafe {
        LocalFree(descriptor as _);
    }
    result.map_err(IpcError::Io)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_user_descriptor_names_only_one_sid() {
        let sddl = current_user_sddl().expect("sddl");
        assert!(sddl.starts_with("D:P(A;;GA;;;S-1-"), "{sddl}");
        assert_eq!(sddl.matches(";;GA;;;").count(), 1, "{sddl}");
    }
}
