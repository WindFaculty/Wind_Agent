//! SSE line assembler (ADR-008 §3).
//!
//! The parser buffers partial lines across reads: a `data:` JSON payload split
//! by the transport is only parsed once its newline arrives. Comment lines
//! (`: OPENROUTER PROCESSING`) and non-`data:` fields are ignored.

/// One complete SSE line, already trimmed of transport framing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SseEvent {
    /// A `data: <payload>` line that is not `[DONE]`.
    Data(String),
    /// The `data: [DONE]` sentinel.
    Done,
}

/// Line buffer for an SSE byte stream.
#[derive(Debug, Default)]
pub struct SseBuffer {
    pending: String,
}

impl SseBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Append a decoded chunk. Incomplete lines stay buffered.
    pub fn push(&mut self, chunk: &str) {
        self.pending.push_str(chunk);
    }

    /// All complete events currently available, in order.
    pub fn drain(&mut self) -> Vec<SseEvent> {
        let mut events = Vec::new();
        while let Some(position) = self.pending.find('\n') {
            let line: String = self.pending.drain(..=position).collect();
            let line = line.trim_end_matches(['\r', '\n']);
            if let Some(event) = parse_line(line) {
                events.push(event);
            }
        }
        events
    }

    /// Flush a trailing line that never received a newline (early EOF).
    pub fn finish(&mut self) -> Vec<SseEvent> {
        let rest = std::mem::take(&mut self.pending);
        let rest = rest.trim();
        if rest.is_empty() {
            Vec::new()
        } else {
            parse_line(rest).into_iter().collect()
        }
    }

    /// Bytes still buffered (used by backpressure diagnostics).
    pub fn buffered_len(&self) -> usize {
        self.pending.len()
    }
}

fn parse_line(line: &str) -> Option<SseEvent> {
    let line = line.trim();
    if line.is_empty() || line.starts_with(':') {
        return None;
    }
    let payload = line.strip_prefix("data:")?.trim();
    if payload == "[DONE]" {
        return Some(SseEvent::Done);
    }
    Some(SseEvent::Data(payload.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffers_lines_split_across_reads() {
        let mut buffer = SseBuffer::new();
        buffer.push("data: {\"a\":");
        assert!(buffer.drain().is_empty());
        buffer.push("1}\ndata: [DONE]\n");
        assert_eq!(
            buffer.drain(),
            vec![SseEvent::Data("{\"a\":1}".to_string()), SseEvent::Done]
        );
    }

    #[test]
    fn ignores_comments_and_other_fields() {
        let mut buffer = SseBuffer::new();
        buffer.push(": OPENROUTER PROCESSING\n");
        buffer.push("event: ping\n");
        buffer.push("data: {\"x\":true}\n\n");
        assert_eq!(
            buffer.drain(),
            vec![SseEvent::Data("{\"x\":true}".to_string())]
        );
    }

    #[test]
    fn finish_flushes_unterminated_line() {
        let mut buffer = SseBuffer::new();
        buffer.push("data: {\"x\":1}");
        let events = buffer.finish();
        assert_eq!(events, vec![SseEvent::Data("{\"x\":1}".to_string())]);
        assert_eq!(buffer.buffered_len(), 0);
    }
}
