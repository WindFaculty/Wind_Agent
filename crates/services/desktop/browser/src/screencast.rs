//! Live screencast capture, frame rate throttling (<= 4 fps), base64 decoding,
//! and short-TTL per-run blob retention (DES-G4-056).

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chromiumoxide::cdp::browser_protocol::page::{
    EventScreencastFrame, ScreencastFrameAckParams, StartScreencastFormat, StartScreencastParams,
    StopScreencastParams,
};
use chromiumoxide::page::Page;
use futures_util::StreamExt;
use futures_util::future::BoxFuture;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use windagent_desktop_api::{BrowserRunState, BrowserUpdate};
use windagent_disk::{ObjectStore, Sha256Hex};
use windagent_types::ContentRef;

use crate::update::BrowserUpdateSink;
pub use windagent_desktop_api::FrameStore;

/// Minimal view of a browser run needed by live screencast capture.
pub(crate) trait ScreencastRun: Send + Sync {
    fn cancel_token(&self) -> &CancellationToken;
    fn state(&self) -> BrowserRunState;
    fn record_frame(&self, content_ref: ContentRef, now: Instant) -> Vec<ContentRef>;
    fn contains_frame(&self, content_ref: &ContentRef) -> bool;
    fn frame_update(&self, content_ref: ContentRef) -> Option<BrowserUpdate>;
}

/// Maximum frames per second emitted via `browser/update` (DES-G4-056).
pub const MAX_SCREENCAST_FPS: u64 = 4;
/// Minimum interval between emitted screencast frames (`250 ms` => `<= 4 fps`).
pub const MIN_FRAME_INTERVAL: Duration = Duration::from_millis(1000 / MAX_SCREENCAST_FPS);
/// Maximum JPEG frame width requested from CDP `Page.startScreencast`.
pub const SCREENCAST_MAX_WIDTH: i64 = 1280;
/// JPEG compression quality for screencast frames.
pub const SCREENCAST_QUALITY: i64 = 75;
/// Send every N-th compositor frame from Chromium, further throttled by [`MIN_FRAME_INTERVAL`].
pub const SCREENCAST_EVERY_NTH_FRAME: i64 = 2;
/// Maximum number of recent frames retained per active run.
pub const MAX_FRAMES_PER_RUN: usize = 4;
/// Short TTL for live screencast frames in the blob store.
pub const FRAME_TTL: Duration = Duration::from_secs(30);

/// Keeps frames as objects of the profile.
pub struct StoreFrameStore {
    objects: ObjectStore,
}

impl StoreFrameStore {
    #[must_use]
    pub fn new(objects: ObjectStore) -> Arc<Self> {
        Arc::new(Self { objects })
    }
}

impl FrameStore for StoreFrameStore {
    fn put_frame<'a>(
        &'a self,
        bytes: &'a [u8],
    ) -> BoxFuture<'a, Result<Option<ContentRef>, String>> {
        let objects = self.objects.clone();
        let bytes = bytes.to_vec();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                objects
                    .put_bytes(&bytes)
                    .map(|hash| Some(ContentRef::new(hash.as_str())))
                    .map_err(|error| error.to_string())
            })
            .await
            .map_err(|error| error.to_string())?
        })
    }

    fn remove_frame(&self, content_ref: &ContentRef) {
        if let Ok(hash) = Sha256Hex::parse(content_ref.as_str()) {
            let _ = self.objects.remove(&hash);
        }
    }
}

#[derive(Default)]
pub struct NoopFrameStore;

impl FrameStore for NoopFrameStore {
    fn put_frame<'a>(
        &'a self,
        _bytes: &'a [u8],
    ) -> BoxFuture<'a, Result<Option<ContentRef>, String>> {
        Box::pin(async { Ok(None) })
    }

    fn remove_frame(&self, _content_ref: &ContentRef) {}
}

/// Simple in-memory [`FrameStore`] for unit/integration tests that do not mount
/// `windagent_disk::ObjectStore`.
#[derive(Default)]
pub struct MemoryFrameStore {
    blobs: Mutex<HashMap<String, Vec<u8>>>,
}

impl MemoryFrameStore {
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    #[must_use]
    pub fn get(&self, content_ref: &ContentRef) -> Option<Vec<u8>> {
        self.blobs
            .lock()
            .ok()
            .and_then(|guard| guard.get(content_ref.as_str()).cloned())
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.blobs.lock().map(|guard| guard.len()).unwrap_or(0)
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl FrameStore for MemoryFrameStore {
    fn put_frame<'a>(
        &'a self,
        bytes: &'a [u8],
    ) -> BoxFuture<'a, Result<Option<ContentRef>, String>> {
        Box::pin(async move {
            let hash = fnv1a_64_hex(bytes);
            if let Ok(mut guard) = self.blobs.lock() {
                guard.insert(hash.clone(), bytes.to_vec());
            }
            Ok(Some(ContentRef::new(hash)))
        })
    }

    fn remove_frame(&self, content_ref: &ContentRef) {
        if let Ok(mut guard) = self.blobs.lock() {
            guard.remove(content_ref.as_str());
        }
    }
}

fn fnv1a_64_hex(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Per-run bounded ring of recent screencast frames with TTL tracking.
#[derive(Debug, Default)]
pub(crate) struct FrameRing {
    entries: VecDeque<(ContentRef, Instant)>,
}

impl FrameRing {
    pub(crate) fn record(&mut self, content_ref: ContentRef, now: Instant) -> Vec<ContentRef> {
        // Refresh timestamp if the exact same frame hash is already tracked.
        self.entries
            .retain(|(existing, _)| existing != &content_ref);
        self.entries.push_back((content_ref, now));
        let mut evicted = self.prune_expired(now);
        while self.entries.len() > MAX_FRAMES_PER_RUN {
            if let Some((old_ref, _)) = self.entries.pop_front() {
                evicted.push(old_ref);
            }
        }
        evicted
    }

    pub(crate) fn prune_expired(&mut self, now: Instant) -> Vec<ContentRef> {
        let mut evicted = Vec::new();
        while let Some((_, created_at)) = self.entries.front() {
            if now.saturating_duration_since(*created_at) >= FRAME_TTL {
                if let Some((old_ref, _)) = self.entries.pop_front() {
                    evicted.push(old_ref);
                }
            } else {
                break;
            }
        }
        evicted
    }

    pub(crate) fn contains(&self, content_ref: &ContentRef) -> bool {
        self.entries
            .iter()
            .any(|(existing, _)| existing == content_ref)
    }
}

pub(crate) struct ScreencastHandle {
    page: Page,
    cancel: CancellationToken,
    task: JoinHandle<()>,
    stopped: Arc<AtomicBool>,
}

impl ScreencastHandle {
    pub(crate) async fn stop(self) {
        self.cancel.cancel();
        if !self.stopped.swap(true, Ordering::SeqCst) {
            let _ = tokio::time::timeout(
                Duration::from_millis(500),
                self.page.execute(StopScreencastParams::default()),
            )
            .await;
        }
        self.task.abort();
    }
}

pub(crate) async fn start_screencast(
    page: Page,
    run: Arc<dyn ScreencastRun>,
    sink_slot: Arc<Mutex<Arc<dyn BrowserUpdateSink>>>,
    store_slot: Arc<Mutex<Arc<dyn FrameStore>>>,
    all_runs: Arc<Mutex<Vec<Arc<dyn ScreencastRun>>>>,
) -> Option<ScreencastHandle> {
    let mut stream = page.event_listener::<EventScreencastFrame>().await.ok()?;
    let params = StartScreencastParams::builder()
        .format(StartScreencastFormat::Jpeg)
        .quality(SCREENCAST_QUALITY)
        .max_width(SCREENCAST_MAX_WIDTH)
        .every_nth_frame(SCREENCAST_EVERY_NTH_FRAME)
        .build();
    if page.execute(params).await.is_err() {
        return None;
    }

    let cancel = CancellationToken::new();
    let task_cancel = cancel.clone();
    let stopped = Arc::new(AtomicBool::new(false));
    let task_stopped = Arc::clone(&stopped);
    let task_page = page.clone();

    let task = tokio::spawn(async move {
        let mut last_emit: Option<Instant> = None;
        loop {
            let event = tokio::select! {
                () = task_cancel.cancelled() => break,
                () = run.cancel_token().cancelled() => break,
                maybe_event = stream.next() => match maybe_event {
                    Some(ev) => ev,
                    None => break,
                }
            };

            let _ = task_page
                .execute(ScreencastFrameAckParams::new(event.session_id))
                .await;

            let state = run.state();
            if matches!(state, BrowserRunState::Paused | BrowserRunState::Closed) {
                break;
            }

            let now = Instant::now();
            if last_emit
                .is_some_and(|prev| now.saturating_duration_since(prev) < MIN_FRAME_INTERVAL)
            {
                continue;
            }

            let Ok(jpeg_bytes) = decode_base64(event.data.as_ref()) else {
                continue;
            };
            if jpeg_bytes.is_empty() {
                continue;
            }

            let store = store_slot
                .lock()
                .map(|guard| Arc::clone(&*guard))
                .unwrap_or_else(|_| Arc::new(NoopFrameStore));
            let Ok(Some(content_ref)) = store.put_frame(&jpeg_bytes).await else {
                continue;
            };

            let evicted = run.record_frame(content_ref.clone(), now);
            remove_unreferenced(&store, &all_runs, evicted);

            last_emit = Some(now);
            if let Ok(sink) = sink_slot.lock()
                && let Some(update) = run.frame_update(content_ref)
            {
                sink.send(update);
            }
        }
        if !task_stopped.swap(true, Ordering::SeqCst) {
            let _ = tokio::time::timeout(
                Duration::from_millis(500),
                task_page.execute(StopScreencastParams::default()),
            )
            .await;
        }
    });

    Some(ScreencastHandle {
        page,
        cancel,
        task,
        stopped,
    })
}

pub(crate) fn remove_unreferenced(
    store: &Arc<dyn FrameStore>,
    all_runs: &Arc<Mutex<Vec<Arc<dyn ScreencastRun>>>>,
    candidates: Vec<ContentRef>,
) {
    if candidates.is_empty() {
        return;
    }
    let runs = all_runs
        .lock()
        .map(|guard| guard.clone())
        .unwrap_or_default();
    for candidate in candidates {
        let still_referenced = runs.iter().any(|run| run.contains_frame(&candidate));
        if !still_referenced {
            store.remove_frame(&candidate);
        }
    }
}

/// Decodes a standard RFC 4648 base64 string (ignoring ASCII whitespace).
pub(crate) fn decode_base64(input: &str) -> Result<Vec<u8>, &'static str> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;
    let mut seen_pad = false;

    for byte in input.bytes() {
        if byte.is_ascii_whitespace() {
            continue;
        }
        if byte == b'=' {
            seen_pad = true;
            continue;
        }
        if seen_pad {
            return Err("unexpected data after base64 padding");
        }
        let val = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err("invalid base64 byte"),
        };
        buf = (buf << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1 << bits) - 1;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_base64_decodes_valid_and_rejects_invalid() {
        assert_eq!(decode_base64("").unwrap(), b"");
        assert_eq!(decode_base64("Zg==").unwrap(), b"f");
        assert_eq!(decode_base64("Zm8=").unwrap(), b"fo");
        assert_eq!(decode_base64("Zm9v").unwrap(), b"foo");
        assert_eq!(decode_base64("Zm9v YmFy\n").unwrap(), b"foobar");
        assert!(decode_base64("Zm9v!").is_err());
        assert!(decode_base64("Zg=a").is_err());
    }

    #[test]
    fn frame_ring_keeps_latest_few_and_evicts_expired_ttl() {
        let mut ring = FrameRing::default();
        let t0 = Instant::now();
        for i in 0..6 {
            let cref = ContentRef::new(format!("frame-{i}"));
            let evicted = ring.record(cref, t0 + Duration::from_millis(i * 300));
            if i >= MAX_FRAMES_PER_RUN as u64 {
                assert_eq!(evicted.len(), 1);
            }
        }
        assert!(ring.contains(&ContentRef::new("frame-5")));
        assert!(!ring.contains(&ContentRef::new("frame-0")));

        let expired = ring.prune_expired(t0 + FRAME_TTL + Duration::from_secs(5));
        assert_eq!(expired.len(), MAX_FRAMES_PER_RUN);
        assert!(ring.entries.is_empty());
    }

    #[test]
    fn frame_ring_refreshes_duplicate_hash_without_evicting() {
        let mut ring = FrameRing::default();
        let t0 = Instant::now();
        let same = ContentRef::new("same-hash");
        assert!(ring.record(same.clone(), t0).is_empty());
        assert!(
            ring.record(same.clone(), t0 + Duration::from_secs(10))
                .is_empty()
        );
        assert!(ring.contains(&same));
        // Still valid at t0 + 35s because timestamp was refreshed at t0 + 10s.
        assert!(ring.prune_expired(t0 + Duration::from_secs(35)).is_empty());
        assert_eq!(ring.prune_expired(t0 + Duration::from_secs(41)), vec![same]);
    }
}
