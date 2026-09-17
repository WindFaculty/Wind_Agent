//! Named-pipe implementation of [`ControlTransport`] (WA03.P3.T1).
//!
//! Wraps `wind_platform::ipc::NamedPipeClient` (message framing + peer auth)
//! behind the transport port, so the shared client and the CLI never touch
//! Windows APIs and can be exercised against a loopback transport in tests.

use crate::control::transport::{ControlTransport, TransportError};
use wind_platform::ipc::{IpcError, NamedPipeClient, PipeOptions};

pub struct PipeTransport {
    channel: String,
    options: PipeOptions,
    client: NamedPipeClient,
}

impl PipeTransport {
    pub fn connect(channel: &str, options: PipeOptions) -> Result<Self, TransportError> {
        let client = NamedPipeClient::connect(channel, &options).map_err(map_ipc)?;
        Ok(Self {
            channel: channel.to_string(),
            options,
            client,
        })
    }
}

impl ControlTransport for PipeTransport {
    fn exchange(&mut self, request: &[u8]) -> Result<Vec<u8>, TransportError> {
        self.client
            .send(request)
            .map_err(|error| TransportError::Framing(error.to_string()))?;
        match self.client.recv() {
            Ok(Some(response)) => Ok(response),
            Ok(None) => Err(TransportError::Io(
                "host closed the control pipe".to_string(),
            )),
            Err(error) => Err(TransportError::Framing(error.to_string())),
        }
    }

    fn reconnect(&mut self) -> Result<(), TransportError> {
        self.client = NamedPipeClient::connect(&self.channel, &self.options).map_err(map_ipc)?;
        Ok(())
    }
}

fn map_ipc(error: IpcError) -> TransportError {
    let message = error.to_string();
    match error {
        IpcError::Busy(_) | IpcError::Io(_) | IpcError::Unsupported(_) => {
            TransportError::Unavailable(message)
        }
        IpcError::Security(_) | IpcError::InvalidName(_) | IpcError::Denied(_) => {
            TransportError::Io(message)
        }
    }
}
