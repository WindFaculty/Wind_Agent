//! The host as the core sees it: each port asks through [`VmHost`].

use std::path::Path;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use tokio::runtime::Handle;
use tokio::sync::broadcast::error::RecvError;
use windagent_types::SessionId;
use windagent_vm_api::{GatewayAccess, SessionFolder, VmHost};

use crate::display::DisplayLeaseHolder;
use crate::ports::{
    ChangeOrigin, FolderChange, FolderWrite, GatewayDoor, ScreenWaiter, VmFolder, VmSession,
};
use crate::service::VmService;

/// Tells the host what commands print and what was synchronised, for as long as
/// the service lives.
pub(super) fn forward_events(service: &VmService, host: &Arc<dyn VmHost>) {
    let mut output = service.subscribe_exec_output();
    let to = Arc::clone(host);
    tokio::spawn(async move {
        loop {
            match output.recv().await {
                Ok((session, exec, text)) => to.exec_output(session.into(), exec, text),
                Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => break,
            }
        }
    });
    let mut synced = service.subscribe_sync();
    let to = Arc::clone(host);
    tokio::spawn(async move {
        loop {
            match synced.recv().await {
                Ok((session, entry)) => to.synced(session.into(), entry),
                Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => break,
            }
        }
    });
}

/// A session of the host.
pub(super) struct HostSession {
    pub host: Arc<dyn VmHost>,
    pub session: SessionFolder,
}

impl VmSession for HostSession {
    fn id(&self) -> SessionId {
        self.session.session_id.clone()
    }

    fn folder(&self) -> Arc<dyn VmFolder> {
        folder(&self.host, self.session.clone())
    }

    fn open_gateway(&self) -> BoxFuture<'_, Result<Box<dyn GatewayDoor>, String>> {
        Box::pin(async move {
            let access = self.host.open_gateway(self.id()).await?;
            Ok(Box::new(Door {
                host: Arc::clone(&self.host),
                session: self.id(),
                access,
            }) as Box<dyn GatewayDoor>)
        })
    }

    fn when_stopped(&self) -> Box<dyn Fn() + Send + Sync> {
        let host = Arc::clone(&self.host);
        let session = self.id();
        Box::new(move || host.machine_stopped(session.clone()))
    }
}

struct Door {
    host: Arc<dyn VmHost>,
    session: SessionId,
    access: GatewayAccess,
}

impl GatewayDoor for Door {
    fn port(&self) -> u16 {
        self.access.port
    }

    fn token(&self) -> String {
        self.access.token.clone()
    }

    fn close(self: Box<Self>) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            // Without a host the door is closed already.
            let closing = self.host.close_gateway(self.session, self.access.token);
            let _ = closing.await;
        })
    }
}

pub(super) fn folder(host: &Arc<dyn VmHost>, session: SessionFolder) -> Arc<dyn VmFolder> {
    Arc::new(HostFolder {
        host: Arc::clone(host),
        session,
        runtime: Handle::current(),
    })
}

struct HostFolder {
    host: Arc<dyn VmHost>,
    session: SessionFolder,
    runtime: Handle,
}

impl VmFolder for HostFolder {
    fn root(&self) -> &Path {
        &self.session.root
    }

    fn display_root(&self) -> &Path {
        &self.session.display_root
    }

    fn revision(&self) -> BoxFuture<'_, u64> {
        Box::pin(async move {
            let revision = self.host.revision(self.session.session_id.clone()).await;
            // Matches no revision, so everything is synchronised.
            revision.unwrap_or(u64::MAX - 1)
        })
    }

    /// Blocks: called on threads for blocking work only.
    fn prepare(&self, path: &str, write: FolderWrite) -> Result<FolderChange, String> {
        let session = self.session.session_id.clone();
        let check = self.host.check(session, path.to_string(), write.clone());
        let version = self.runtime.block_on(check)?;
        Ok(FolderChange {
            path: path.to_string(),
            write,
            version,
        })
    }

    fn commit<'a>(
        &'a self,
        origin: ChangeOrigin,
        changes: Vec<FolderChange>,
    ) -> BoxFuture<'a, Result<(), String>> {
        self.host.commit(origin, changes)
    }
}

/// The session on the host that waits for its screen.
pub(super) struct HostWaiter {
    pub host: Arc<dyn VmHost>,
    pub session: SessionId,
}

impl ScreenWaiter for HostWaiter {
    fn screen_ready(
        &self,
        display: String,
        socket: String,
        holder: DisplayLeaseHolder,
    ) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let told = self
                .host
                .screen_ready(self.session.clone(), display, socket, holder)
                .await;
            if let Err(error) = told {
                eprintln!(
                    "windagent-vm-service: the host did not hear of the screen of {}: {error}",
                    self.session
                );
            }
        })
    }
}
