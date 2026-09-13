//! Startup reconciliation: non-terminal model requests are interrupted; the
//! runtime never assumes a provider is still executing.

use crate::domain::turn::InterruptReport;
use crate::error::AgentError;
use crate::events::{payload, EventSpec};
use crate::facade::AgentRuntime;
use crate::ports::turn_repository::InterruptRequestRequest;
use serde_json::json;
use wind_domain::CorrelationId;

impl AgentRuntime {
    pub fn reconcile_interrupted(
        &self,
        correlation_id: &CorrelationId,
    ) -> Result<InterruptReport, AgentError> {
        let requests = self.repository.nonterminal_requests()?;
        let mut report = InterruptReport::default();
        for request in requests {
            let event = EventSpec::new(
                "model.request.interrupted",
                payload([
                    ("request_id", json!(request.request_id)),
                    ("turn_id", json!(request.turn_id.as_str())),
                    ("previous_state", json!(request.state)),
                    ("completion_receipt", json!(false)),
                ]),
            );
            let result = self.repository.interrupt_request(InterruptRequestRequest {
                request_id: request.request_id,
                session_id: request.session_id,
                correlation_id: correlation_id.clone(),
                event,
            })?;
            if let Some(pointer) = result.event {
                report.interrupted_requests += 1;
                self.events.publish(&[pointer]);
            }
        }
        Ok(report)
    }
}
