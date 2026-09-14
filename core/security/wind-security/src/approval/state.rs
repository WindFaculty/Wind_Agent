//! Approval lifecycle state owned by the security capability (P13).
//!
//! Moved from `wind-domain`: the persisted approval request state
//! (G04 §9). Transition validity is decided by the approval runtime.

wind_kernel::string_enum!(
    /// Approval request lifecycle (G04 §9).
    ApprovalState {
        Pending => "PENDING",
        Approved => "APPROVED",
        Denied => "DENIED",
        Expired => "EXPIRED",
        Revoked => "REVOKED",
    }
);
