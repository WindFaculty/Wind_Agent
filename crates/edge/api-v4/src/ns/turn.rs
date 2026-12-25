//! Sending a message, stopping and steering the answer.

use windagent_api_macros::dto;

use crate::error::ApiError;
use crate::value::{
    BlobId, Empty, LineRange, ModelRef, SafeU64, SessionId, TextQuote, TurnId,
};

crate::methods! {
    group A;
    /// Sends a message. The answer arrives on topic `session:<id>`. Starts the
    /// machine of the session first when it is off.
    command "turn.start" TurnStart(TurnStartParams) -> TurnStartResult, timeout_ms 180_000;
    /// Stops a turn. The turn ends with state `cancelled`.
    command "turn.cancel" TurnCancel(TurnCancelParams) -> Empty;
    /// Adds a message to a running turn without stopping it.
    command "turn.steer" TurnSteer(TurnSteerParams) -> TurnSteerResult;
}

#[dto]
pub enum TurnState {
    Queued,
    Running,
    Cancelling,
    Cancelled,
    Completed,
    Failed,
    /// Cut off by a restart; `session.resume` continues it.
    Interrupted,
}

#[dto]
pub struct Turn {
    pub turn_id: TurnId,
    pub session_id: SessionId,
    pub state: TurnState,
    pub model_ref: ModelRef,
    pub started_ms: Option<SafeU64>,
    pub finished_ms: Option<SafeU64>,
    /// Set when the turn failed.
    pub error: Option<ApiError>,
}

/// Part of a message. A host that cannot use a type answers `unsupported`.
#[dto]
pub enum ContentBlock {
    Text {
        text: String,
    },
    /// A file of the workspace, or some lines of it.
    File {
        path: String,
        range: Option<LineRange>,
    },
    /// A passage the user selected in a file; the request about it is in a `text` block.
    Quote {
        path: String,
        quote: TextQuote,
        /// Lines of the source, when the file is shown as text.
        range: Option<LineRange>,
    },
    Image {
        source: ImageSource,
        /// `image/png`, `image/jpeg`, `image/webp` or `image/gif`.
        media_type: String,
        /// Shown when the image cannot be, and given to models that read only text.
        alt: Option<String>,
    },
}

#[dto(tag = "kind")]
pub enum ImageSource {
    /// Sent with the message. Together with the rest of the message it must fit in one frame.
    Inline { base64: String },
    /// Returned by the host for images already in the history.
    Blob { blob_id: BlobId },
    /// An image file in the workspace.
    File { path: String },
}

#[dto]
pub struct TurnStartParams {
    pub session_id: SessionId,
    pub content: Vec<ContentBlock>,
    /// Changes the model of the session before the turn starts.
    pub model_ref: Option<ModelRef>,
}

#[dto]
pub struct TurnStartResult {
    pub turn: Turn,
}

#[dto]
pub struct TurnCancelParams {
    pub session_id: SessionId,
    pub turn_id: TurnId,
}

#[dto]
pub struct TurnSteerParams {
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub content: Vec<ContentBlock>,
}

#[dto]
pub struct TurnSteerResult {
    /// `false` when the turn already ended: send the content with `turn.start`.
    pub accepted: bool,
}
