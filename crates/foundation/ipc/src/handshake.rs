//! Token and build-id handshake before JSON-RPC messages start.
//!
//! The token is generated with the operating system RNG and is sent only in
//! the first handshake frame (the parent gives it to the child through the
//! stdin [`Bootstrap`](crate::Bootstrap) line). It never appears in errors,
//! `Debug` output or logs.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::Transport;
use crate::error::IpcError;

pub(crate) const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
pub const MAX_HANDSHAKE_BYTES: usize = 16 * 1024;

#[derive(Serialize, Deserialize)]
struct Hello {
    build_id: String,
    token: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum AckError {
    Auth,
    BuildMismatch { build_id: String },
    Invalid,
}

#[derive(Serialize, Deserialize)]
struct HelloAck {
    ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    build_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<AckError>,
}

/// Generates a 32-byte random token as 64 lowercase hex characters.
pub fn new_token() -> Result<String, IpcError> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes)
        .map_err(|error| IpcError::Io(std::io::Error::other(format!("random source: {error}"))))?;
    let mut token = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        token.push(char::from(HEX[usize::from(byte >> 4)]));
        token.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    Ok(token)
}

/// Compares two tokens without data-dependent branches on their contents.
#[must_use]
pub fn token_matches(expected: &str, provided: &str) -> bool {
    let expected = expected.as_bytes();
    let provided = provided.as_bytes();
    if expected.len() != provided.len() {
        return false;
    }
    let mut difference = 0u8;
    for index in 0..expected.len() {
        difference |= expected[index] ^ provided[index];
    }
    difference == 0
}

async fn write_handshake<T: AsyncWrite + Unpin, S: Serialize>(
    writer: &mut T,
    value: &S,
) -> Result<(), IpcError> {
    let payload = serde_json::to_vec(value)?;
    if payload.len() > MAX_HANDSHAKE_BYTES {
        return Err(IpcError::FrameTooLarge {
            size: payload.len(),
            max: MAX_HANDSHAKE_BYTES,
        });
    }
    let length = u32::try_from(payload.len()).map_err(|_| IpcError::FrameTooLarge {
        size: payload.len(),
        max: MAX_HANDSHAKE_BYTES,
    })?;
    writer.write_all(&length.to_be_bytes()).await?;
    writer.write_all(&payload).await?;
    writer.flush().await?;
    Ok(())
}

async fn read_handshake<T: AsyncRead + Unpin>(reader: &mut T) -> Result<Vec<u8>, IpcError> {
    let mut header = [0u8; 4];
    if let Err(error) = reader.read_exact(&mut header).await {
        return Err(if error.kind() == std::io::ErrorKind::UnexpectedEof {
            IpcError::Closed
        } else {
            IpcError::Io(error)
        });
    }
    let length = u32::from_be_bytes(header) as usize;
    if length > MAX_HANDSHAKE_BYTES {
        return Err(IpcError::FrameTooLarge {
            size: length,
            max: MAX_HANDSHAKE_BYTES,
        });
    }
    let mut payload = vec![0u8; length];
    if let Err(error) = reader.read_exact(&mut payload).await {
        return Err(if error.kind() == std::io::ErrorKind::UnexpectedEof {
            IpcError::Closed
        } else {
            IpcError::Io(error)
        });
    }
    Ok(payload)
}

async fn client_inner<T: Transport>(
    transport: &mut T,
    build_id: &str,
    token: &str,
) -> Result<(), IpcError> {
    write_handshake(
        transport,
        &Hello {
            build_id: build_id.to_owned(),
            token: token.to_owned(),
        },
    )
    .await?;
    let payload = read_handshake(transport).await?;
    let ack: HelloAck = serde_json::from_slice(&payload)
        .map_err(|_| IpcError::InvalidMessage("invalid handshake reply".into()))?;
    if ack.ok {
        let Some(server_build) = ack.build_id else {
            return Err(IpcError::InvalidMessage(
                "handshake reply has no build id".into(),
            ));
        };
        if server_build != build_id {
            return Err(IpcError::BuildMismatch {
                local: build_id.to_owned(),
                remote: server_build,
            });
        }
        return Ok(());
    }
    match ack.error {
        Some(AckError::Auth) => Err(IpcError::AuthFailed),
        Some(AckError::BuildMismatch { build_id: remote }) => Err(IpcError::BuildMismatch {
            local: build_id.to_owned(),
            remote,
        }),
        _ => Err(IpcError::InvalidMessage("handshake rejected".into())),
    }
}

async fn server_inner<T: Transport>(
    transport: &mut T,
    build_id: &str,
    token: &str,
) -> Result<(), IpcError> {
    let payload = read_handshake(transport).await?;
    let hello: Hello = serde_json::from_slice(&payload)
        .map_err(|_| IpcError::InvalidMessage("invalid handshake hello".into()))?;
    if !token_matches(token, &hello.token) {
        let _ = write_handshake(
            transport,
            &HelloAck {
                ok: false,
                build_id: Some(build_id.to_owned()),
                error: Some(AckError::Auth),
            },
        )
        .await;
        return Err(IpcError::AuthFailed);
    }
    if hello.build_id != build_id {
        let _ = write_handshake(
            transport,
            &HelloAck {
                ok: false,
                build_id: Some(build_id.to_owned()),
                error: Some(AckError::BuildMismatch {
                    build_id: build_id.to_owned(),
                }),
            },
        )
        .await;
        return Err(IpcError::BuildMismatch {
            local: build_id.to_owned(),
            remote: hello.build_id,
        });
    }
    write_handshake(
        transport,
        &HelloAck {
            ok: true,
            build_id: Some(build_id.to_owned()),
            error: None,
        },
    )
    .await?;
    Ok(())
}

pub(crate) async fn client<T: Transport>(
    transport: &mut T,
    build_id: &str,
    token: &str,
) -> Result<(), IpcError> {
    match tokio::time::timeout(HANDSHAKE_TIMEOUT, client_inner(transport, build_id, token)).await {
        Ok(result) => result,
        Err(_) => Err(IpcError::Timeout),
    }
}

pub(crate) async fn server<T: Transport>(
    transport: &mut T,
    build_id: &str,
    token: &str,
) -> Result<(), IpcError> {
    match tokio::time::timeout(HANDSHAKE_TIMEOUT, server_inner(transport, build_id, token)).await {
        Ok(result) => result,
        Err(_) => Err(IpcError::Timeout),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_is_64_hex_and_compares_exactly() {
        let first = new_token().expect("token");
        let second = new_token().expect("token");
        assert_eq!(first.len(), 64);
        assert!(first.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_ne!(first, second);
        assert!(token_matches(&first, &first));
        assert!(!token_matches(&first, &second));
        assert!(!token_matches(&first, &first[..63]));
    }
}
