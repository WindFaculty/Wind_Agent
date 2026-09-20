//! `wind-capture` — the WA06 capture, encode and mux contract kit.
//!
//! Capture is a separate process from the UI and the model loop. This crate
//! owns the recording/segment state machine, the bounded media
//! pipeline, the encoder probe/selection contract, the segmented container
//! ledger and crash recovery. Media I/O stays behind ports; the control plane
//! carries commands and metadata only, never media buffers.
//!
//! See `README.md` for the routing table and `ARCHITECTURE.md` for authority.

#![allow(clippy::result_large_err)]

pub mod adapter;
pub mod audio;
pub mod control;
pub mod disk;
pub mod encoding;
pub mod error;
pub mod fixture;
pub mod media;
pub mod native;
pub mod profile;
pub mod retention;
pub mod segments;
pub mod video;
pub mod worker;

pub use adapter::{CaptureAdapter, CAPTURE_OPERATIONS};
pub use audio::{AudioPipeline, AudioRoute, AudioTrack, AvSyncMonitor, AvSyncSample, RouteKind};
pub use control::{
    CaptureTarget, ControlReceipt, IdempotencyLedger, Marker, RecordingCommand, RecordingSpec,
    RecordingState, StopReason, TargetKind,
};
pub use disk::DiskReserve;
pub use encoding::{select_encoder, Codec, EncoderProbe, EncoderSelection};
pub use error::CaptureError;
pub use media::{DecodeReport, FFmpegTool, MediaInfo, MediaSpec, PINNED_FFMPEG_MAJOR};
pub use native::{NativeRecorder, NativeRecoveryReport};
pub use profile::{
    AcceptanceThresholds, BufferLimits, QualityProfile, RunMetrics,
};
pub use retention::{
    ArtifactClass, RetentionDecision, RetentionPolicy, RetentionReference,
};
pub use segments::{
    container, export, recovery, sha256_hex, DiskSegmentStore, InMemorySegmentStore,
    PublishReceipt, RecoveryReport, SegmentFormat, SegmentId, SegmentLedger, SegmentRecord,
    SegmentState, SegmentStore,
};
pub use video::{DropPolicy, Frame, FrameQueue, PushOutcome};
pub use worker::{CaptureConfig, CaptureRecording, CaptureWorker, RecordingStatus};
