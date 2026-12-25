//! The machine service as the host uses it, in this process or in its own.

use std::ops::Deref;
use std::sync::{Arc, Mutex, PoisonError};

use windagent_vm::runtime::ProbeResult;
use windagent_vm::{VmManager, VmRoot, VmSessionRecord};
use windagent_vm_api::{OwnMachines, Screens, SharedMachines, Terminals};

use super::host::VmHostSide;

type Probe = Arc<dyn Fn(&VmRoot) -> ProbeResult + Send + Sync>;

pub struct Vm {
    /// Machines of one session, and those only the user has.
    pub own: Arc<dyn OwnMachines>,
    pub shared: Arc<dyn SharedMachines>,
    pub screens: Arc<dyn Screens>,
    pub terminals: Arc<dyn Terminals>,
    pub(super) host: Arc<VmHostSide>,
    /// Only reads what is on the disk: the service changes it.
    disk: VmManager,
    /// What a test says instead of the check of this computer.
    probe: Mutex<Option<Probe>>,
}

/// Its events are those of the host side.
impl Deref for Vm {
    type Target = VmHostSide;

    fn deref(&self) -> &VmHostSide {
        &self.host
    }
}

impl Vm {
    /// `service` answers all four contracts.
    #[must_use]
    pub fn new<S>(service: Arc<S>, host: Arc<VmHostSide>, root: VmRoot) -> Arc<Self>
    where
        S: OwnMachines + SharedMachines + Screens + Terminals + 'static,
    {
        Self::with(
            Arc::clone(&service) as _,
            Arc::clone(&service) as _,
            Arc::clone(&service) as _,
            service,
            host,
            root,
        )
    }

    #[must_use]
    pub fn with(
        own: Arc<dyn OwnMachines>,
        shared: Arc<dyn SharedMachines>,
        screens: Arc<dyn Screens>,
        terminals: Arc<dyn Terminals>,
        host: Arc<VmHostSide>,
        root: VmRoot,
    ) -> Arc<Self> {
        Arc::new(Self {
            own,
            shared,
            screens,
            terminals,
            host,
            disk: VmManager::new(root),
            probe: Mutex::default(),
        })
    }

    #[must_use]
    pub fn root(&self) -> &VmRoot {
        self.disk.root()
    }

    /// What is known of the machine of a session, running or not.
    #[must_use]
    pub fn record(&self, session: &str) -> Option<VmSessionRecord> {
        self.disk.record(session).ok().flatten()
    }

    /// Whether this computer can run machines: Hypervisor Platform and the
    /// package. A debug build says no with `WINDAGENT_TEST_DISABLE_WHP=1`.
    #[must_use]
    pub fn probe(&self) -> ProbeResult {
        #[cfg(any(test, debug_assertions))]
        if std::env::var("WINDAGENT_TEST_DISABLE_WHP")
            .is_ok_and(|value| value == "1" || value.eq_ignore_ascii_case("true"))
        {
            return ProbeResult::Unavailable(
                "Hypervisor Platform (WHP) bị tắt bởi WINDAGENT_TEST_DISABLE_WHP (kiểm thử)."
                    .to_string(),
            );
        }
        let probe = self.probe.lock().unwrap_or_else(PoisonError::into_inner);
        match probe.clone() {
            Some(probe) => probe(self.root()),
            None => self.disk.probe(),
        }
    }

    #[doc(hidden)]
    pub fn set_probe_override(&self, probe: Option<Probe>) {
        *self.probe.lock().unwrap_or_else(PoisonError::into_inner) = probe;
    }
}
