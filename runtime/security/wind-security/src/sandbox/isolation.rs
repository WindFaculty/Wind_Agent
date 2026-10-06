//! Capability based selection for OS process isolation.
//!
//! A backend probe is a cheap claim about availability. The process launcher
//! remains responsible for enforcing the selected mechanism at spawn time.
//! An unavailable backend never authorizes an unconfined process.

use std::sync::Arc;

use super::preflight::EnforcementMechanism;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IsolationRequest {
    pub process_isolation: bool,
    pub filesystem_isolation: bool,
    pub network_isolation: bool,
    pub desktop: bool,
    pub browser: bool,
    pub disposable: bool,
    pub persistent: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IsolationCapabilities {
    pub process_isolation: bool,
    pub filesystem_isolation: bool,
    pub network_isolation: bool,
    pub desktop: bool,
    pub browser: bool,
    pub disposable: bool,
    pub persistent: bool,
}

impl IsolationCapabilities {
    fn satisfies(self, request: IsolationRequest) -> bool {
        (!request.process_isolation || self.process_isolation)
            && (!request.filesystem_isolation || self.filesystem_isolation)
            && (!request.network_isolation || self.network_isolation)
            && (!request.desktop || self.desktop)
            && (!request.browser || self.browser)
            && (!request.disposable || self.disposable)
            && (!request.persistent || self.persistent)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IsolationError {
    BackendUnavailable { backend: &'static str },
    CapabilityUnavailable,
    PreparationFailed { backend: &'static str },
    PolicyDenied,
}

impl IsolationError {
    fn fallback_eligible(&self) -> bool {
        matches!(
            self,
            Self::BackendUnavailable { .. } | Self::PreparationFailed { .. }
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IsolationProbe {
    pub available: bool,
    pub capabilities: IsolationCapabilities,
}

/// A backend provides a plan binding; actual OS setup happens in the launcher.
pub trait IsolationBackend: Send + Sync + std::fmt::Debug {
    fn id(&self) -> &'static str;
    fn probe(&self) -> IsolationProbe;
    fn prepare(&self) -> Result<EnforcementMechanism, IsolationError>;
}

#[derive(Debug, Clone)]
pub struct AppContainerBackend {
    pub available: bool,
    pub process_tree_job_object: bool,
}

impl IsolationBackend for AppContainerBackend {
    fn id(&self) -> &'static str {
        "appcontainer"
    }

    fn probe(&self) -> IsolationProbe {
        IsolationProbe {
            available: self.available && self.process_tree_job_object,
            capabilities: IsolationCapabilities {
                process_isolation: self.process_tree_job_object,
                filesystem_isolation: self.available,
                network_isolation: self.available,
                desktop: false,
                browser: false,
                disposable: false,
                persistent: false,
            },
        }
    }

    fn prepare(&self) -> Result<EnforcementMechanism, IsolationError> {
        if !self.probe().available {
            return Err(IsolationError::BackendUnavailable { backend: self.id() });
        }
        Ok(EnforcementMechanism::AppContainer)
    }
}

/// Ordered candidates. Only availability and preparation failures can try the
/// next backend; a policy denial or unmet requirement ends selection.
#[derive(Debug, Clone)]
pub struct IsolationRouter {
    backends: Vec<Arc<dyn IsolationBackend>>,
}

impl IsolationRouter {
    pub fn new(backends: Vec<Arc<dyn IsolationBackend>>) -> Self {
        Self { backends }
    }

    pub fn select(
        &self,
        request: IsolationRequest,
    ) -> Result<EnforcementMechanism, IsolationError> {
        let mut compatible = false;
        for backend in &self.backends {
            let probe = backend.probe();
            if !probe.capabilities.satisfies(request) {
                continue;
            }
            compatible = true;
            if !probe.available {
                continue;
            }
            match backend.prepare() {
                Ok(EnforcementMechanism::AppContainer) => {
                    return Ok(EnforcementMechanism::AppContainer)
                }
                Ok(_) => {
                    return Err(IsolationError::PreparationFailed {
                        backend: backend.id(),
                    })
                }
                Err(error) if error.fallback_eligible() => continue,
                Err(error) => return Err(error),
            }
        }
        if compatible {
            Err(IsolationError::BackendUnavailable {
                backend: "all-compatible-backends",
            })
        } else {
            Err(IsolationError::CapabilityUnavailable)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug)]
    struct Candidate {
        id: &'static str,
        available: bool,
        capabilities: IsolationCapabilities,
        result: Result<EnforcementMechanism, IsolationError>,
        calls: Arc<AtomicUsize>,
    }

    impl IsolationBackend for Candidate {
        fn id(&self) -> &'static str {
            self.id
        }
        fn probe(&self) -> IsolationProbe {
            IsolationProbe {
                available: self.available,
                capabilities: self.capabilities,
            }
        }
        fn prepare(&self) -> Result<EnforcementMechanism, IsolationError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.result.clone()
        }
    }

    fn request() -> IsolationRequest {
        IsolationRequest {
            process_isolation: true,
            filesystem_isolation: true,
            network_isolation: true,
            ..IsolationRequest::default()
        }
    }

    fn candidate(
        id: &'static str,
        available: bool,
        capabilities: IsolationCapabilities,
        result: Result<EnforcementMechanism, IsolationError>,
    ) -> (Arc<dyn IsolationBackend>, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        (
            Arc::new(Candidate {
                id,
                available,
                capabilities,
                result,
                calls: calls.clone(),
            }),
            calls,
        )
    }

    fn full() -> IsolationCapabilities {
        IsolationCapabilities {
            process_isolation: true,
            filesystem_isolation: true,
            network_isolation: true,
            ..IsolationCapabilities::default()
        }
    }

    #[test]
    fn selects_first_compatible_backend() {
        let (first, a) = candidate(
            "first",
            true,
            full(),
            Ok(EnforcementMechanism::AppContainer),
        );
        let (second, b) = candidate(
            "second",
            true,
            full(),
            Ok(EnforcementMechanism::AppContainer),
        );
        assert_eq!(
            IsolationRouter::new(vec![first, second]).select(request()),
            Ok(EnforcementMechanism::AppContainer)
        );
        assert_eq!(a.load(Ordering::SeqCst), 1);
        assert_eq!(b.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn unavailable_or_failed_preparation_tries_next() {
        let (first, a) = candidate(
            "first",
            false,
            full(),
            Ok(EnforcementMechanism::AppContainer),
        );
        let (second, b) = candidate(
            "second",
            true,
            full(),
            Err(IsolationError::PreparationFailed { backend: "second" }),
        );
        let (third, c) = candidate(
            "third",
            true,
            full(),
            Ok(EnforcementMechanism::AppContainer),
        );
        assert_eq!(
            IsolationRouter::new(vec![first, second, third]).select(request()),
            Ok(EnforcementMechanism::AppContainer)
        );
        assert_eq!(a.load(Ordering::SeqCst), 0);
        assert_eq!(b.load(Ordering::SeqCst), 1);
        assert_eq!(c.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn policy_denial_never_falls_back() {
        let (first, _) = candidate("first", true, full(), Err(IsolationError::PolicyDenied));
        let (second, calls) = candidate(
            "second",
            true,
            full(),
            Ok(EnforcementMechanism::AppContainer),
        );
        assert_eq!(
            IsolationRouter::new(vec![first, second]).select(request()),
            Err(IsolationError::PolicyDenied)
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn unmet_security_requirement_never_downgrades() {
        let weak = IsolationCapabilities {
            process_isolation: true,
            filesystem_isolation: true,
            network_isolation: false,
            ..IsolationCapabilities::default()
        };
        let (backend, calls) =
            candidate("weak", true, weak, Ok(EnforcementMechanism::AppContainer));
        assert_eq!(
            IsolationRouter::new(vec![backend]).select(request()),
            Err(IsolationError::CapabilityUnavailable)
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn appcontainer_does_not_claim_disposable_desktop() {
        let router = IsolationRouter::new(vec![Arc::new(AppContainerBackend {
            available: true,
            process_tree_job_object: true,
        })]);
        let request = IsolationRequest {
            desktop: true,
            disposable: true,
            ..request()
        };
        assert_eq!(
            router.select(request),
            Err(IsolationError::CapabilityUnavailable)
        );
    }
}
