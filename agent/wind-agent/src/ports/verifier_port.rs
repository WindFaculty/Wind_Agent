//! Verification port. The coding loop asks the verifier for a deterministic
//! verdict; the implementation runs criteria through its own tool dispatch.
//!
//! **This is a test seam, not an infrastructure port.** `ports/mod.rs` says
//! the composition root supplies "verification transport", but it does not: the
//! only production implementation is [`crate::verification::VerificationRunner`]
//! inside this crate, and the other two implementations are fakes in test
//! targets. You will not find an `impl VerifierPort` under `wind-runtime/` or
//! `infrastructure/` — do not go looking.
//!
//! Which checks should run at all is a separate port, and the composition root
//! does implement that one: [`VerificationTargetPort`](super::verification_targets::VerificationTargetPort).

use crate::domain::verification::{VerificationRequest, VerificationResult};
use wind_kernel::RuntimeError;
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
