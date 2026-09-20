//! Deterministic transports used by CI and the system gate. No network, no
//! credentials, 100% reproducible.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};

use crate::error::MeshyError;
use crate::request::MeshyRequest;
use crate::transport::{
    AssetFetcher, FetchError, MeshyTransport, SubmitReceipt, TaskStatus,
};

/// A scripted `MeshyTransport`.
#[derive(Debug, Default)]
pub struct FixtureTransport {
    inner: RefCell<TransportScript>,
}

#[derive(Debug, Default)]
struct TransportScript {
    submit: VecDeque<Result<SubmitReceipt, MeshyError>>,
    poll: VecDeque<Result<TaskStatus, MeshyError>>,
    submit_calls: usize,
    poll_calls: usize,
    submitted: Vec<MeshyRequest>,
    polled_ids: Vec<String>,
}

impl FixtureTransport {
    pub fn new() -> Self {
        Self::default()
    }

    /// Script the next create outcome.
    pub fn push_submit(&self, outcome: Result<SubmitReceipt, MeshyError>) {
        self.inner.borrow_mut().submit.push_back(outcome);
    }

    /// Script the next poll outcome.
    pub fn push_poll(&self, outcome: Result<TaskStatus, MeshyError>) {
        self.inner.borrow_mut().poll.push_back(outcome);
    }

    pub fn submit_calls(&self) -> usize {
        self.inner.borrow().submit_calls
    }

    pub fn poll_calls(&self) -> usize {
        self.inner.borrow().poll_calls
    }

    pub fn submitted_requests(&self) -> Vec<MeshyRequest> {
        self.inner.borrow().submitted.clone()
    }

    pub fn polled_ids(&self) -> Vec<String> {
        self.inner.borrow().polled_ids.clone()
    }
}

impl MeshyTransport for FixtureTransport {
    fn submit(&self, request: &MeshyRequest) -> Result<SubmitReceipt, MeshyError> {
        let mut script = self.inner.borrow_mut();
        script.submit_calls += 1;
        script.submitted.push(request.clone());
        script
            .submit
            .pop_front()
            .unwrap_or_else(|| Err(MeshyError::Transport {
                message: "fixture transport has no scripted submit response".to_string(),
            }))
    }

    fn poll(&self, task_id: &str) -> Result<TaskStatus, MeshyError> {
        let mut script = self.inner.borrow_mut();
        script.poll_calls += 1;
        script.polled_ids.push(task_id.to_string());
        script
            .poll
            .pop_front()
            .unwrap_or_else(|| Err(MeshyError::Transport {
                message: "fixture transport has no scripted poll response".to_string(),
            }))
    }
}

/// A scripted `AssetFetcher`.
#[derive(Debug, Default)]
pub struct FixtureFetcher {
    inner: RefCell<FetcherScript>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchOutcome {
    Bytes(Vec<u8>),
    Expired(u16),
    NotFound,
    Transport(String),
}

#[derive(Debug, Default)]
struct FetcherScript {
    responses: HashMap<String, VecDeque<FetchOutcome>>,
    calls: Vec<String>,
}

impl FixtureFetcher {
    pub fn new() -> Self {
        Self::default()
    }

    /// Queue one response for `url`; multiple calls pop in order.
    pub fn script(&self, url: impl Into<String>, outcome: FetchOutcome) {
        self.inner
            .borrow_mut()
            .responses
            .entry(url.into())
            .or_default()
            .push_back(outcome);
    }

    pub fn calls(&self) -> Vec<String> {
        self.inner.borrow().calls.clone()
    }

    pub fn call_count(&self, url: &str) -> usize {
        self.inner
            .borrow()
            .calls
            .iter()
            .filter(|called| called.as_str() == url)
            .count()
    }
}

impl AssetFetcher for FixtureFetcher {
    fn fetch(&self, url: &str) -> Result<Vec<u8>, FetchError> {
        let mut script = self.inner.borrow_mut();
        script.calls.push(url.to_string());
        let outcome = script
            .responses
            .get_mut(url)
            .and_then(VecDeque::pop_front)
            .unwrap_or(FetchOutcome::Transport(format!(
                "fixture fetcher has no scripted response for {url}"
            )));
        match outcome {
            FetchOutcome::Bytes(bytes) => Ok(bytes),
            FetchOutcome::Expired(status) => Err(FetchError::Expired { status }),
            FetchOutcome::NotFound => Err(FetchError::NotFound),
            FetchOutcome::Transport(message) => Err(FetchError::Transport { message }),
        }
    }
}
