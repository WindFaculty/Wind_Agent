/// One thing said in a session, with its place in the session's log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptLine {
    pub seq: u64,
    pub said: Said,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Said {
    /// Typed by the user, never by the program on their behalf.
    User(String),
    Assistant {
        text: String,
        tools: Vec<String>,
    },
    ToolResult {
        tool: String,
        text: String,
        is_error: bool,
    },
}
