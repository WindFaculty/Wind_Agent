//! Verification port. The coding loop asks the verifier for a deterministic
//! verdict; the implementation runs criteria through its own tool dispatch.

use crate::domain::verification::{VerificationRequest, VerificationResult};
use wind_domain::RuntimeError;
use wind_model::domain::CancelToken;

use crate::ports::tool_port::WorkspaceContext;

pub trait VerifierPort: Send + Sync {
    fn run(
        &self,
        request: &VerificationRequest,
        workspace: &dyn WorkspaceContext,
        cancel: &CancelToken,
    ) -> Result<VerificationResult, RuntimeError>;
}
