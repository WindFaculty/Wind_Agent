//! In-memory span recorder for the code map's runtime view.
//!
//! Records metadata only: callers pass RPC, tool and model names, never
//! parameters, prompts, paths, content or error messages. Off by default; while
//! off, creating a span is one atomic load.

use std::{
    collections::VecDeque,
    future::Future,
    sync::{
        Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use tokio::task::futures::TaskLocalFuture;
use windagent_types::SafeU64;

pub const MAX_TRACES: usize = 50;
pub const MAX_SPANS_PER_TRACE: usize = 2_000;
const MAX_NAME_CHARS: usize = 120;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TraceSummary {
    pub trace_id: String,
    /// Root span name, normally the RPC method or `turn`.
    pub name: String,
    pub started_ms: SafeU64,
    pub duration_us: SafeU64,
    pub spans: SafeU64,
    pub dropped_spans: SafeU64,
    pub error: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TraceSpan {
    pub span_id: SafeU64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "windagent_types::optional::deserialize"
    )]
    pub parent_id: Option<SafeU64>,
    pub name: String,
    /// `rpc`, `turn`, `model`, `tool`, `index`.
    pub category: String,
    pub start_us: SafeU64,
    /// Absent while the span is still open.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "windagent_types::optional::deserialize"
    )]
    pub duration_us: Option<SafeU64>,
    pub error: bool,
}

#[derive(Clone, Copy)]
pub struct Context {
    recorder: &'static Recorder,
    trace: u64,
    span: usize,
}

tokio::task_local! {
    static CURRENT: Option<Context>;
}

struct SpanRecord {
    parent: Option<usize>,
    name: String,
    category: &'static str,
    start_us: u64,
    duration_us: Option<u64>,
    error: bool,
}

struct Trace {
    id: u64,
    started: Instant,
    started_ms: u64,
    spans: Vec<SpanRecord>,
    dropped: u64,
}

struct Store {
    traces: VecDeque<Trace>,
    last_id: u64,
}

pub struct Recorder {
    enabled: AtomicBool,
    store: Mutex<Store>,
}

pub static GLOBAL: Recorder = Recorder::new();

/// Starts a span on the process-wide recorder.
pub fn span(name: &str, category: &'static str) -> Span {
    GLOBAL.span(name, category)
}

/// Keeps the current span as the parent inside `future`, e.g. across `tokio::spawn`.
pub fn in_current<F: Future>(future: F) -> TaskLocalFuture<Option<Context>, F> {
    CURRENT.scope(current(), future)
}

fn current() -> Option<Context> {
    CURRENT.try_with(|context| *context).ok().flatten()
}

fn micros(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_micros()).unwrap_or(u64::MAX)
}

impl Recorder {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            enabled: AtomicBool::new(false),
            store: Mutex::new(Store {
                traces: VecDeque::new(),
                last_id: 0,
            }),
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
    }

    fn lock(&self) -> MutexGuard<'_, Store> {
        self.store.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A span under the task's current span, or the root of a new trace.
    pub fn span(&'static self, name: &str, category: &'static str) -> Span {
        if !self.enabled() {
            return Span { context: None };
        }
        Span {
            context: self.open(name, category),
        }
    }

    fn open(&'static self, name: &str, category: &'static str) -> Option<Context> {
        let parent = current().filter(|context| std::ptr::eq(context.recorder, self));
        let name: String = name.chars().take(MAX_NAME_CHARS).collect();
        let mut store = self.lock();
        let trace = match parent {
            // The parent's trace may have been evicted since it started.
            Some(parent) => store.traces.iter_mut().find(|t| t.id == parent.trace)?,
            None => {
                if store.traces.len() == MAX_TRACES {
                    store.traces.pop_front();
                }
                store.last_id += 1;
                let id = store.last_id;
                let started_ms = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
                store.traces.push_back(Trace {
                    id,
                    started: Instant::now(),
                    started_ms,
                    spans: Vec::new(),
                    dropped: 0,
                });
                store.traces.back_mut()?
            }
        };
        if trace.spans.len() == MAX_SPANS_PER_TRACE {
            trace.dropped += 1;
            return None;
        }
        let start_us = micros(trace.started);
        trace.spans.push(SpanRecord {
            parent: parent.map(|context| context.span),
            name,
            category,
            start_us,
            duration_us: None,
            error: false,
        });
        Some(Context {
            recorder: self,
            trace: trace.id,
            span: trace.spans.len() - 1,
        })
    }

    fn close(&self, context: Context, error: bool) {
        // Spans still open when recording stops stay without a duration.
        if !self.enabled() {
            return;
        }
        let mut store = self.lock();
        let Some(trace) = store.traces.iter_mut().find(|t| t.id == context.trace) else {
            return;
        };
        let now = micros(trace.started);
        if let Some(span) = trace.spans.get_mut(context.span) {
            span.duration_us = Some(now.saturating_sub(span.start_us));
            span.error = error;
        }
    }

    /// Newest first.
    pub fn summaries(&self) -> Vec<TraceSummary> {
        self.lock().traces.iter().rev().map(summary).collect()
    }

    pub fn trace(&self, trace_id: &str) -> Option<(TraceSummary, Vec<TraceSpan>)> {
        let id: u64 = trace_id.strip_prefix('t')?.parse().ok()?;
        let store = self.lock();
        let trace = store.traces.iter().find(|t| t.id == id)?;
        let spans = trace
            .spans
            .iter()
            .enumerate()
            .map(|(index, span)| TraceSpan {
                span_id: SafeU64::saturating(index as u64 + 1),
                parent_id: span
                    .parent
                    .map(|parent| SafeU64::saturating(parent as u64 + 1)),
                name: span.name.clone(),
                category: span.category.to_string(),
                start_us: SafeU64::saturating(span.start_us),
                duration_us: span.duration_us.map(SafeU64::saturating),
                error: span.error,
            })
            .collect();
        Some((summary(trace), spans))
    }
}

impl Default for Recorder {
    fn default() -> Self {
        Self::new()
    }
}

/// An open trace reports the time covered by what has been recorded so far.
fn summary(trace: &Trace) -> TraceSummary {
    let duration_us = trace
        .spans
        .first()
        .and_then(|root| root.duration_us)
        .unwrap_or_else(|| {
            trace
                .spans
                .iter()
                .map(|span| span.start_us + span.duration_us.unwrap_or(0))
                .max()
                .unwrap_or(0)
        });
    TraceSummary {
        trace_id: format!("t{}", trace.id),
        name: trace
            .spans
            .first()
            .map(|root| root.name.clone())
            .unwrap_or_default(),
        started_ms: SafeU64::saturating(trace.started_ms),
        duration_us: SafeU64::saturating(duration_us),
        spans: SafeU64::saturating(trace.spans.len() as u64),
        dropped_spans: SafeU64::saturating(trace.dropped),
        error: trace.spans.iter().any(|span| span.error),
    }
}

/// RAII guard. Dropping it without [`Span::finish`] (an early return or a
/// cancelled future) closes the span as failed.
#[must_use]
pub struct Span {
    context: Option<Context>,
}

impl Span {
    /// Runs `future` with this span as the parent of spans it creates.
    pub fn scope<F: Future>(&self, future: F) -> TaskLocalFuture<Option<Context>, F> {
        CURRENT.scope(self.context.or_else(current), future)
    }

    pub fn finish(mut self, ok: bool) {
        if let Some(context) = self.context.take() {
            context.recorder.close(context, !ok);
        }
    }
}

impl Drop for Span {
    fn drop(&mut self) {
        if let Some(context) = self.context.take() {
            context.recorder.close(context, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recorder() -> &'static Recorder {
        let recorder: &'static Recorder = Box::leak(Box::new(Recorder::new()));
        recorder.set_enabled(true);
        recorder
    }

    fn block_on<F: Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime")
            .block_on(future)
    }

    fn names(recorder: &Recorder, id: &str) -> Vec<(String, Option<u64>, bool)> {
        recorder
            .trace(id)
            .expect("trace")
            .1
            .into_iter()
            .map(|span| (span.name, span.parent_id.map(SafeU64::get), span.error))
            .collect()
    }

    #[test]
    fn a_child_keeps_its_parent_across_spawn() {
        let recorder = recorder();
        block_on(async {
            let root = recorder.span("turn", "turn");
            root.scope(async {
                tokio::spawn(in_current(async {
                    recorder.span("tool", "tool").finish(true);
                }))
                .await
                .expect("join");
            })
            .await;
            root.finish(true);
        });
        assert_eq!(
            names(recorder, "t1"),
            [
                ("turn".into(), None, false),
                ("tool".into(), Some(1), false)
            ]
        );
    }

    #[test]
    fn interleaved_traces_do_not_mix() {
        let recorder = recorder();
        let work = |name: &'static str| async move {
            let root = recorder.span(name, "rpc");
            root.scope(async {
                tokio::task::yield_now().await;
                let child = recorder.span(name, "tool");
                tokio::task::yield_now().await;
                child.finish(true);
            })
            .await;
            root.finish(true);
        };
        block_on(async {
            tokio::join!(tokio::spawn(work("a")), tokio::spawn(work("b")))
                .0
                .expect("join");
        });
        for summary in recorder.summaries() {
            let spans = names(recorder, &summary.trace_id);
            assert_eq!(spans.len(), 2);
            assert!(spans.iter().all(|span| span.0 == summary.name));
        }
        assert_eq!(recorder.summaries().len(), 2);
    }

    #[test]
    fn a_span_dropped_midway_closes_as_failed() {
        let recorder = recorder();
        block_on(async {
            let work = async {
                let _span = recorder.span("slow", "tool");
                std::future::pending::<()>().await;
            };
            tokio::select! {
                biased;
                () = work => {}
                () = tokio::task::yield_now() => {}
            }
        });
        let (summary, spans) = recorder.trace("t1").expect("trace");
        assert!(spans[0].error && spans[0].duration_us.is_some());
        assert!(summary.error);
    }

    #[test]
    fn old_traces_and_excess_spans_are_bounded() {
        let recorder = recorder();
        for _ in 0..MAX_TRACES + 3 {
            recorder.span("r", "rpc").finish(true);
        }
        assert_eq!(recorder.summaries().len(), MAX_TRACES);
        assert!(recorder.trace("t3").is_none());
        block_on(async {
            let root = recorder.span("big", "turn");
            root.scope(async {
                for _ in 0..MAX_SPANS_PER_TRACE + 5 {
                    recorder.span("s", "tool").finish(true);
                }
            })
            .await;
            root.finish(true);
        });
        let summary = recorder.summaries().remove(0);
        assert_eq!(summary.spans.get(), MAX_SPANS_PER_TRACE as u64);
        assert_eq!(summary.dropped_spans.get(), 6);
    }

    #[test]
    fn switching_off_keeps_open_spans_readable_without_a_duration() {
        let recorder = recorder();
        recorder.set_enabled(false);
        recorder.span("ignored", "rpc").finish(true);
        assert!(recorder.summaries().is_empty());
        recorder.set_enabled(true);
        let open = recorder.span("open", "turn");
        recorder.set_enabled(false);
        open.finish(true);
        let (_, spans) = recorder.trace("t1").expect("trace");
        assert!(spans[0].duration_us.is_none() && !spans[0].error);
    }

    /// Prints the figures quoted in the report; run with `--nocapture`.
    #[test]
    fn measure_span_cost() {
        const ROUNDS: u32 = 1_000_000;
        let recorder = recorder();
        for enabled in [false, true] {
            recorder.set_enabled(enabled);
            let started = Instant::now();
            block_on(async {
                let mut left = ROUNDS;
                while left > 0 {
                    // A fresh root keeps the enabled run below the span cap.
                    let root = recorder.span("turn", "turn");
                    let batch = left.min(1_000);
                    root.scope(async {
                        for _ in 0..batch {
                            std::hint::black_box(recorder.span("tool", "tool")).finish(true);
                        }
                    })
                    .await;
                    root.finish(true);
                    left -= batch;
                }
            });
            println!(
                "span cost, recording {}: {:.1} ns",
                if enabled { "on" } else { "off" },
                started.elapsed().as_nanos() as f64 / f64::from(ROUNDS)
            );
        }
    }
}
