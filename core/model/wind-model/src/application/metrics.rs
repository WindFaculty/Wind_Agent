//! Gateway metrics (G03 §74). Instrumentation only; no credential or prompt
//! content is recorded. Moved from `wind-model-gateway` at P05.

use crate::domain::Usage;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};

/// Process-wide counters for the model gateway.
#[derive(Debug, Default)]
pub struct GatewayMetrics {
    pub requests_total: AtomicU64,
    pub requests_completed: AtomicU64,
    pub request_errors: AtomicU64,
    pub timeouts: AtomicU64,
    pub cancelled_requests: AtomicU64,
    pub fallback_count: AtomicU64,
    pub active_requests: AtomicU64,
    pub input_tokens: AtomicU64,
    pub output_tokens: AtomicU64,
    pub reasoning_tokens: AtomicU64,
    pub time_to_first_token_ms_total: AtomicU64,
    pub time_to_first_token_samples: AtomicU64,
    pub stream_duration_ms_total: AtomicU64,
    pub stream_buffer_depth_max: AtomicU64,
}

impl GatewayMetrics {
    pub fn request_started(&self) {
        self.requests_total.fetch_add(1, Ordering::Relaxed);
        self.active_requests.fetch_add(1, Ordering::Relaxed);
    }

    pub fn request_finished(&self) {
        self.active_requests.fetch_sub(1, Ordering::Relaxed);
    }

    pub fn completed(&self) {
        self.requests_completed.fetch_add(1, Ordering::Relaxed);
    }

    pub fn failed(&self) {
        self.request_errors.fetch_add(1, Ordering::Relaxed);
    }

    pub fn timeout(&self) {
        self.timeouts.fetch_add(1, Ordering::Relaxed);
    }

    pub fn cancelled(&self) {
        self.cancelled_requests.fetch_add(1, Ordering::Relaxed);
    }

    pub fn fallback(&self) {
        self.fallback_count.fetch_add(1, Ordering::Relaxed);
    }

    pub fn observe_usage(&self, usage: &Usage) {
        if let Some(value) = usage.input_tokens {
            self.input_tokens.fetch_add(value, Ordering::Relaxed);
        }
        if let Some(value) = usage.output_tokens {
            self.output_tokens.fetch_add(value, Ordering::Relaxed);
        }
        if let Some(value) = usage.reasoning_tokens {
            self.reasoning_tokens.fetch_add(value, Ordering::Relaxed);
        }
    }

    pub fn observe_first_token(&self, elapsed_ms: u64) {
        self.time_to_first_token_ms_total
            .fetch_add(elapsed_ms, Ordering::Relaxed);
        self.time_to_first_token_samples
            .fetch_add(1, Ordering::Relaxed);
    }

    pub fn observe_stream_duration(&self, elapsed_ms: u64) {
        self.stream_duration_ms_total
            .fetch_add(elapsed_ms, Ordering::Relaxed);
    }

    pub fn observe_buffer_depth(&self, depth: u64) {
        self.stream_buffer_depth_max
            .fetch_max(depth, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> Value {
        let samples = self.time_to_first_token_samples.load(Ordering::Relaxed);
        let ttft_avg = if samples > 0 {
            Some(self.time_to_first_token_ms_total.load(Ordering::Relaxed) as f64 / samples as f64)
        } else {
            None
        };
        json!({
            "model_requests_total": self.requests_total.load(Ordering::Relaxed),
            "model_requests_completed": self.requests_completed.load(Ordering::Relaxed),
            "request_errors": self.request_errors.load(Ordering::Relaxed),
            "timeouts": self.timeouts.load(Ordering::Relaxed),
            "cancelled_requests": self.cancelled_requests.load(Ordering::Relaxed),
            "fallback_count": self.fallback_count.load(Ordering::Relaxed),
            "active_model_requests": self.active_requests.load(Ordering::Relaxed),
            "input_tokens": self.input_tokens.load(Ordering::Relaxed),
            "output_tokens": self.output_tokens.load(Ordering::Relaxed),
            "reasoning_tokens": self.reasoning_tokens.load(Ordering::Relaxed),
            "time_to_first_token_ms_avg": ttft_avg,
            "stream_duration_ms_total": self.stream_duration_ms_total.load(Ordering::Relaxed),
            "stream_buffer_depth_max": self.stream_buffer_depth_max.load(Ordering::Relaxed),
        })
    }
}
