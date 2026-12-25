//! The contracts of the machine service, answered by [`VmService`].

mod host;
mod own;
mod programs;
mod runs;
mod screens;
mod sessions;
mod shared;
mod traits;
mod upkeep;

use std::sync::Arc;

use windagent_service::{Handler, Handlers};
use windagent_vm_api::{
    OwnMachinesHandler, ScreensHandler, SharedMachinesHandler, TerminalsHandler, VmHost,
};

use self::runs::Runs;
use crate::service::VmService;

/// The machine service with the host it calls.
pub struct Front {
    service: Arc<VmService>,
    host: Arc<dyn VmHost>,
    runs: Runs,
}

impl Front {
    /// Needs a Tokio runtime.
    #[must_use]
    pub fn new(service: Arc<VmService>, host: Arc<dyn VmHost>) -> Arc<Self> {
        host::forward_events(&service, &host);
        Arc::new(Self {
            service,
            host,
            runs: Runs::default(),
        })
    }

    #[must_use]
    pub fn service(&self) -> &Arc<VmService> {
        &self.service
    }

    /// Answers every contract of the service.
    #[must_use]
    pub fn handler(self: &Arc<Self>) -> impl Handler + use<> {
        Handlers(vec![
            Arc::new(OwnMachinesHandler(Arc::clone(self) as _)),
            Arc::new(SharedMachinesHandler(Arc::clone(self) as _)),
            Arc::new(ScreensHandler(Arc::clone(self) as _)),
            Arc::new(TerminalsHandler(Arc::clone(self) as _)),
        ])
    }
}
