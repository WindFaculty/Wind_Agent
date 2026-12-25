//! What a browser needs from whoever runs it.

use futures_util::future::BoxFuture;
use windagent_types::ContentRef;

use crate::BrowserUpdate;

/// Sink for ephemeral `browser/update` notifications (not persisted to event log).
pub trait BrowserUpdateSink: Send + Sync {
    fn send(&self, update: BrowserUpdate);
}

/// Blob store interface for ephemeral screencast frames.
pub trait FrameStore: Send + Sync {
    /// Stores raw JPEG bytes and returns their [`ContentRef`], or `Ok(None)` when disabled.
    fn put_frame<'a>(
        &'a self,
        bytes: &'a [u8],
    ) -> BoxFuture<'a, Result<Option<ContentRef>, String>>;
    /// Removes an evicted or expired frame from the blob store.
    fn remove_frame(&self, content_ref: &ContentRef);
}
