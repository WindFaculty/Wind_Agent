//! Raw captured pixels and the bounded pipe that carries them to the encoder.
//!
//! `crate::video::Frame` is a metadata-only contract: it names a frame, it does
//! not hold one. Pixels are large and transient, so they never enter that
//! queue. They travel through this pipe instead, and the pipe is the *same*
//! bound as the frame queue, expressed in the unit that matters for memory:
//! frames in flight. The producer never blocks — under encoder contention it
//! drops the newest frame and counts it, so memory cannot grow without bound
//! (`ARCHITECTURE.md` invariant 4).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
use std::sync::Arc;

use super::error::WgcError;

/// Bytes per pixel in the capture format this crate requests
/// (`ColorFormat::Rgba8`, and FFmpeg's `rgba`).
pub const BYTES_PER_PIXEL: usize = 4;

/// One captured frame's pixels, tightly packed RGBA8, row-major, no padding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawFrame {
    pub sequence: u64,
    /// Milliseconds since the recording clock started, from a monotonic
    /// `Instant` — not from `SystemRelativeTime`, which would need the QPC
    /// epoch to become a duration.
    pub timestamp_ms: u64,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// The exact byte length a frame of `width` x `height` must carry.
pub const fn frame_bytes(width: u32, height: u32) -> usize {
    width as usize * height as usize * BYTES_PER_PIXEL
}

impl RawFrame {
    /// A frame is only usable if it carries exactly the pixels its geometry
    /// claims. A short or long frame would desynchronise the rawvideo stream,
    /// so it is rejected here rather than written to the encoder.
    pub fn validate(&self) -> Result<(), WgcError> {
        let expected = frame_bytes(self.width, self.height);
        if expected == 0 {
            return Err(WgcError::NoFramesCaptured);
        }
        if self.rgba.len() != expected {
            return Err(WgcError::FrameSizeChanged {
                first: format!("{expected}B expected for {}x{}", self.width, self.height),
                later: format!("{}B actually carried", self.rgba.len()),
            });
        }
        Ok(())
    }

    pub fn byte_len(&self) -> usize {
        self.rgba.len()
    }
}

/// A validated sub-rectangle of a capture item, in the `buffer_crop` argument
/// order (start inclusive, end exclusive).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CropRect {
    pub start_x: u32,
    pub start_y: u32,
    pub end_x: u32,
    pub end_y: u32,
}

impl CropRect {
    pub fn width(&self) -> u32 {
        self.end_x.saturating_sub(self.start_x)
    }

    pub fn height(&self) -> u32 {
        self.end_y.saturating_sub(self.start_y)
    }
}

/// A region of a capture target, in the target's own pixel coordinates.
///
/// Windows Graphics Capture has no region primitive: it captures whole items
/// (a monitor or a window) and nothing smaller. A region is therefore
/// implemented as a crop of the enclosing item, which is exactly what
/// `windows-capture` exposes (`Frame::buffer_crop`). Coordinates are relative
/// to the item, not to the virtual desktop; see the module docs of
/// `super::target` for what that costs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegionRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl RegionRect {
    pub fn new(x: u32, y: u32, width: u32, height: u32) -> Result<Self, WgcError> {
        if width == 0 || height == 0 {
            return Err(WgcError::TargetNotFound(format!(
                "region {width}x{height} at ({x},{y}) has no area"
            )));
        }
        Ok(Self {
            x,
            y,
            width,
            height,
        })
    }

    /// Resolve against the item's real size, or refuse. A region that would
    /// read past the surface is a caller error, not something to silently clamp
    /// to whatever fits.
    pub fn crop_within(&self, item_width: u32, item_height: u32) -> Result<CropRect, WgcError> {
        let end_x = self.x.saturating_add(self.width);
        let end_y = self.y.saturating_add(self.height);
        if end_x > item_width || end_y > item_height {
            return Err(WgcError::RegionOutOfBounds {
                rect: format!("({},{}) {}x{}", self.x, self.y, self.width, self.height),
                item_width,
                item_height,
            });
        }
        Ok(CropRect {
            start_x: self.x,
            start_y: self.y,
            end_x,
            end_y,
        })
    }
}

/// What one `push` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipeOutcome {
    /// Handed to the encoder thread.
    Queued,
    /// The pipe was full, so the newest frame was dropped and counted. The
    /// encoder is behind; keeping this frame would grow memory.
    Dropped { sequence: u64 },
}

/// A read-only handle on the pipe's counters. `FramePipe` itself is moved into
/// the capture thread, so the recorder keeps one of these to report the drop
/// count that invariant 4 requires in the recording metrics.
#[derive(Debug, Clone)]
pub struct PipeStats {
    pushed: Arc<AtomicU64>,
    dropped: Arc<AtomicU64>,
}

impl PipeStats {
    pub fn pushed(&self) -> u64 {
        self.pushed.load(Ordering::Relaxed)
    }

    /// Frames refused because the encoder was behind.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

/// The producer half of the bounded pixel pipe.
#[derive(Debug)]
pub struct FramePipe {
    sender: SyncSender<RawFrame>,
    capacity: usize,
    pushed: Arc<AtomicU64>,
    dropped: Arc<AtomicU64>,
}

impl FramePipe {
    /// `capacity` is frames in flight, so the memory bound is
    /// `capacity * width * height * 4` — see [`FramePipe::bound_bytes`].
    pub fn new(capacity: usize) -> (Self, FrameReceiver) {
        let (pipe, receiver, _stats) = Self::with_stats(capacity);
        (pipe, receiver)
    }

    /// The same pipe, plus a handle the caller keeps after the producer half has
    /// moved into the capture thread.
    pub fn with_stats(capacity: usize) -> (Self, FrameReceiver, PipeStats) {
        let capacity = capacity.max(1);
        let (sender, receiver) = sync_channel(capacity);
        let pushed = Arc::new(AtomicU64::new(0));
        let dropped = Arc::new(AtomicU64::new(0));
        let stats = PipeStats {
            pushed: pushed.clone(),
            dropped: dropped.clone(),
        };
        (
            Self {
                sender,
                capacity,
                pushed,
                dropped,
            },
            FrameReceiver { receiver },
            stats,
        )
    }

    /// The hard upper bound on pixel bytes this pipe can hold, given the frame
    /// geometry. This is the number invariant 4 is about.
    pub fn bound_bytes(&self, width: u32, height: u32) -> u64 {
        self.capacity as u64 * frame_bytes(width, height) as u64
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn stats(&self) -> PipeStats {
        PipeStats {
            pushed: self.pushed.clone(),
            dropped: self.dropped.clone(),
        }
    }

    pub fn pushed(&self) -> u64 {
        self.pushed.load(Ordering::Relaxed)
    }

    /// Frames refused because the encoder was behind. Part of the recording
    /// metrics, exactly like `FrameQueue::dropped`.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Never blocks and never allocates unboundedly: a full pipe drops.
    pub fn push(&self, frame: RawFrame) -> PipeOutcome {
        self.pushed.fetch_add(1, Ordering::Relaxed);
        match self.sender.try_send(frame) {
            Ok(()) => PipeOutcome::Queued,
            Err(TrySendError::Full(frame)) => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
                PipeOutcome::Dropped {
                    sequence: frame.sequence,
                }
            }
            // The encoder is gone. There is nothing to drop onto, so the frame
            // is simply gone; the caller learns from its own receive loop.
            Err(TrySendError::Disconnected(_)) => PipeOutcome::Dropped { sequence: 0 },
        }
    }
}

/// The consumer half. Returning `None` means the producer is finished, which is
/// the only signal the encoder waits for.
#[derive(Debug)]
pub struct FrameReceiver {
    receiver: Receiver<RawFrame>,
}

impl FrameReceiver {
    pub fn recv(&self) -> Option<RawFrame> {
        self.receiver.recv().ok()
    }

    pub fn recv_timeout(&self, timeout: std::time::Duration) -> Option<RawFrame> {
        self.receiver.recv_timeout(timeout).ok()
    }

    pub fn try_recv(&self) -> Option<RawFrame> {
        self.receiver.try_recv().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(sequence: u64, width: u32, height: u32) -> RawFrame {
        RawFrame {
            sequence,
            timestamp_ms: sequence * 16,
            width,
            height,
            rgba: vec![0xAB; frame_bytes(width, height)],
        }
    }

    #[test]
    fn the_pipe_is_bounded_so_memory_cannot_grow_under_contention() {
        // The invariant: with no consumer, a 2-frame pipe must retain exactly 2
        // frames no matter how many arrive. This is the memory half of
        // `ARCHITECTURE.md` invariant 4.
        let (pipe, receiver) = FramePipe::new(2);
        for sequence in 0..1_000 {
            pipe.push(frame(sequence, 1_920, 1_080));
        }
        assert_eq!(pipe.pushed(), 1_000);
        assert_eq!(pipe.dropped(), 998, "998 frames refused, not buffered");
        assert_eq!(receiver.try_recv().map(|f| f.sequence), Some(0));
        assert_eq!(receiver.try_recv().map(|f| f.sequence), Some(1));
        assert!(receiver.try_recv().is_none(), "the pipe held more than 2");
    }

    #[test]
    fn the_memory_bound_is_measured_in_pixels_not_in_frames() {
        let (pipe, _receiver) = FramePipe::new(2);
        assert_eq!(pipe.bound_bytes(1_920, 1_080), 2 * 1_920 * 1_080 * 4);
        assert_eq!(
            pipe.bound_bytes(0, 1_080),
            0,
            "a zero-width item bounds nothing"
        );
    }

    #[test]
    fn a_zero_capacity_pipe_is_clamped_to_one_in_flight_frame() {
        let (pipe, _receiver) = FramePipe::new(0);
        assert_eq!(pipe.capacity(), 1);
    }

    #[test]
    fn the_drop_count_survives_the_producer_half_moving_to_its_thread() {
        // The recorder must be able to report the drops after the pipe itself
        // has been handed to the capture thread, so the counters are shared.
        let (pipe, receiver, stats) = FramePipe::with_stats(2);
        let moved = pipe; // this is what `start_free_threaded` does with it
        for sequence in 0..10 {
            moved.push(frame(sequence, 4, 4));
        }
        assert_eq!(stats.pushed(), 10);
        assert_eq!(stats.dropped(), 8);
        assert_eq!(moved.dropped(), stats.dropped(), "one source of truth");
        assert_eq!(receiver.try_recv().map(|f| f.sequence), Some(0));
    }

    #[test]
    fn dropping_is_counted_and_names_the_lost_frame() {
        let (pipe, receiver) = FramePipe::new(1);
        assert_eq!(pipe.push(frame(7, 4, 4)), PipeOutcome::Queued);
        assert_eq!(
            pipe.push(frame(8, 4, 4)),
            PipeOutcome::Dropped { sequence: 8 }
        );
        assert_eq!(pipe.dropped(), 1);
        assert_eq!(receiver.try_recv().map(|f| f.sequence), Some(7));
    }

    #[test]
    fn a_frame_that_does_not_match_its_geometry_is_refused() {
        let mut short = frame(0, 4, 4);
        short.rgba.pop();
        assert!(
            short.validate().is_err(),
            "a short frame would shift the rawvideo stream"
        );

        assert!(frame(0, 4, 4).validate().is_ok());

        let mut empty = frame(0, 0, 0);
        empty.rgba.clear();
        assert!(matches!(empty.validate(), Err(WgcError::NoFramesCaptured)));
    }

    #[test]
    fn a_region_is_validated_against_the_item_it_crops_out_of() {
        let region = RegionRect::new(10, 20, 100, 50).unwrap();
        let crop = region.crop_within(640, 480).unwrap();
        assert_eq!(
            crop,
            CropRect {
                start_x: 10,
                start_y: 20,
                end_x: 110,
                end_y: 70,
            }
        );
        assert_eq!(crop.width(), 100);
        assert_eq!(crop.height(), 50);

        // Exactly filling the item is legal; one pixel past it is not.
        let full = RegionRect::new(0, 0, 640, 480).unwrap();
        assert!(full.crop_within(640, 480).is_ok());
        let over = RegionRect::new(0, 0, 641, 480).unwrap();
        assert!(matches!(
            over.crop_within(640, 480),
            Err(WgcError::RegionOutOfBounds { .. })
        ));
        let off_edge = RegionRect::new(600, 0, 100, 10).unwrap();
        assert!(off_edge.crop_within(640, 480).is_err());
    }

    #[test]
    fn a_region_with_no_area_is_refused_rather_than_clamped() {
        assert!(RegionRect::new(0, 0, 0, 10).is_err());
        assert!(RegionRect::new(0, 0, 10, 0).is_err());
    }
}
