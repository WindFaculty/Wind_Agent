//! Credential resolution port (P05).
//!
//! The model capability only knows how to *ask* for a credential reference.
//! The composition root implements this port over a concrete credential store
//! (OS credential manager, environment, ...); no secret value ever crosses the
//! model domain.

use crate::domain::credential::{CredentialError, CredentialMaterial, CredentialReference};

/// Resolves a credential reference into short-lived material. Implementations
/// must be cheap, must not log the value and must classify every failure as a
/// [`CredentialError`].
pub trait CredentialResolver: Send + Sync {
    fn resolve(
        &self,
        reference: &CredentialReference,
    ) -> Result<CredentialMaterial, CredentialError>;
}
