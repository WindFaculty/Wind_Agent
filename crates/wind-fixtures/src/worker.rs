//! Worker fixture for G05: valid response, invalid schema, hang, crash and
//! stale response behaviours. No Python process is spawned at G01; the fixture
//! simulates the IPC client contract deterministically.

use crate::legacy::WorkerClient;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::Mutex;
use wind_kernel::{ErrorCode, RuntimeError};

use super::provider::FIXTURE_CORRELATION_ID;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WorkerBehavior {
    ValidResponse { result: Value },
    InvalidSchema { result: Value },
    Hang,
    Crash,
    StaleResponse { result: Value },
}

#[derive(Debug, Default)]
pub struct WorkerFixture {
    behaviors: Mutex<VecDeque<WorkerBehavior>>,
    calls: Mutex<Vec<String>>,
}

impl WorkerFixture {
    pub fn new(behaviors: Vec<WorkerBehavior>) -> Self {
        Self {
            behaviors: Mutex::new(behaviors.into()),
            calls: Mutex::new(Vec::new()),
        }
    }

    pub fn full_matrix() -> Self {
        Self::new(vec![
            WorkerBehavior::ValidResponse {
                result: json!({"plan": {"steps": []}, "confidence": 0.7}),
            },
            WorkerBehavior::InvalidSchema {
                result: json!({"plan": {"steps": "not-an-array"}}),
            },
            WorkerBehavior::Hang,
            WorkerBehavior::Crash,
            WorkerBehavior::StaleResponse {
                result: json!({"plan": {"steps": []}}),
            },
        ])
    }

    pub fn calls(&self) -> Vec<String> {
        self.calls.lock().expect("worker fixture poisoned").clone()
    }
}

impl WorkerClient for WorkerFixture {
    fn call(&self, method: &str, _params: Value) -> Result<Value, RuntimeError> {
        self.calls
            .lock()
            .expect("worker fixture poisoned")
            .push(method.to_string());
        let behavior = self
            .behaviors
            .lock()
            .expect("worker fixture poisoned")
            .pop_front()
            .ok_or_else(|| {
                RuntimeError::new(
                    ErrorCode::Internal,
                    "worker fixture has no remaining behaviors",
                    FIXTURE_CORRELATION_ID,
                )
            })?;

        match behavior {
            WorkerBehavior::ValidResponse { result } => Ok(result),
            WorkerBehavior::InvalidSchema { .. } => Err(RuntimeError::new(
                ErrorCode::ProtocolError,
                "worker response failed schema validation",
                FIXTURE_CORRELATION_ID,
            )),
            WorkerBehavior::Hang => Err(RuntimeError::new(
                ErrorCode::IpcTimeout,
                "worker did not answer before deadline",
                FIXTURE_CORRELATION_ID,
            )),
            WorkerBehavior::Crash => Err(RuntimeError::new(
                ErrorCode::ProtocolError,
                "worker process exited unexpectedly",
                FIXTURE_CORRELATION_ID,
            )),
            WorkerBehavior::StaleResponse { .. } => Err(RuntimeError::new(
                ErrorCode::ProtocolError,
                "worker response belongs to a stale generation",
                FIXTURE_CORRELATION_ID,
            )),
        }
    }
}
