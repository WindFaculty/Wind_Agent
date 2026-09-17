//! Submit reconciliation (WA05.P3.T4).
//!
//! When a submit response is lost the only safe move is to ask the external
//! system (the server-side oracle) whether the operation committed. A reconcile
//! never issues a second submit.

use crate::backend::{BrowserBackend, OracleState};

/// Ask the oracle for the authoritative state of an external operation.
pub fn reconcile_submit(backend: &dyn BrowserBackend, external_operation_id: &str) -> OracleState {
    backend.oracle(external_operation_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::FixtureBrowser;
    use serde_json::json;

    #[test]
    fn reconcile_reports_the_committed_state_without_resubmitting() {
        let mut fixture = FixtureBrowser::seed();
        let selector = crate::backend::Selector::new("#form", "frame-main", 1);
        let _ = fixture.submit(&selector, &json!({"name": "wind"}), "ext_9");
        assert_eq!(fixture.submit_attempts(), 1);
        let state = reconcile_submit(&fixture, "ext_9");
        assert!(matches!(state, OracleState::Committed { .. }));
        assert_eq!(
            fixture.submit_attempts(),
            1,
            "reconcile must not submit again"
        );
        assert!(matches!(
            reconcile_submit(&fixture, "ext_missing"),
            OracleState::Absent
        ));
    }
}
