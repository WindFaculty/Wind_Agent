//! Incremental Server-Sent Events framing.
//!
//! Handles LF and CRLF line endings, comments, multi-line `data:` fields,
//! `event:` names, an unterminated final line at EOF and UTF-8 code points
//! split across transport chunks.

use crate::error::GatewayError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    pub event: Option<String>,
    pub data: String,
}

#[derive(Default)]
pub struct SseParser {
    buffer: Vec<u8>,
    data: Vec<String>,
    event: Option<String>,
}

impl SseParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds raw bytes; completed events are appended to `out`.
    pub fn feed(&mut self, chunk: &[u8], out: &mut Vec<SseEvent>) -> Result<(), GatewayError> {
        self.buffer.extend_from_slice(chunk);
        while let Some(position) = self.buffer.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=position).collect();
            self.line(&line[..line.len() - 1], out)?;
        }
        Ok(())
    }

    /// Flushes a final line and event that EOF left without a terminator.
    pub fn finish(&mut self, out: &mut Vec<SseEvent>) -> Result<(), GatewayError> {
        if !self.buffer.is_empty() {
            let line = std::mem::take(&mut self.buffer);
            self.line(&line, out)?;
        }
        self.dispatch(out);
        Ok(())
    }

    fn line(&mut self, line: &[u8], out: &mut Vec<SseEvent>) -> Result<(), GatewayError> {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() {
            self.dispatch(out);
            return Ok(());
        }
        let text = std::str::from_utf8(line)
            .map_err(|_| GatewayError::Network("invalid UTF-8 in SSE stream".into()))?;
        let (field, value) = match text.find(':') {
            Some(index) => (&text[..index], &text[index + 1..]),
            None => (text, ""),
        };
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "data" => self.data.push(value.to_string()),
            "event" => self.event = Some(value.to_string()),
            // `:` comments, `id:` and `retry:` carry nothing we need.
            _ => {}
        }
        Ok(())
    }

    fn dispatch(&mut self, out: &mut Vec<SseEvent>) {
        if self.data.is_empty() {
            self.event = None;
            return;
        }
        out.push(SseEvent {
            event: self.event.take(),
            data: std::mem::take(&mut self.data).join("\n"),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn events(input: &[u8]) -> Vec<SseEvent> {
        let mut parser = SseParser::new();
        let mut events = Vec::new();
        parser.feed(input, &mut events).unwrap();
        parser.finish(&mut events).unwrap();
        events
    }

    fn data(input: &[u8]) -> Vec<String> {
        events(input).into_iter().map(|event| event.data).collect()
    }

    #[test]
    fn parses_lf_and_crlf() {
        assert_eq!(data(b"data: a\n\ndata: b\r\n\r\n"), vec!["a", "b"]);
    }

    #[test]
    fn keeps_alive_comments_are_ignored() {
        assert_eq!(data(b": ping\r\n\r\ndata: x\r\n\r\n"), vec!["x"]);
    }

    #[test]
    fn joins_multiple_data_lines_with_newline() {
        assert_eq!(data(b"data: line1\ndata: line2\n\n"), vec!["line1\nline2"]);
    }

    #[test]
    fn handles_chunks_split_anywhere() {
        let mut parser = SseParser::new();
        let mut events = Vec::new();
        for byte in b"data: hel\r\n\r\ndata: lo\r\n\r\n" {
            parser.feed(&[*byte], &mut events).unwrap();
        }
        parser.finish(&mut events).unwrap();
        assert_eq!(
            events
                .iter()
                .map(|event| event.data.as_str())
                .collect::<Vec<_>>(),
            vec!["hel", "lo"]
        );
    }

    #[test]
    fn handles_split_utf8_codepoint() {
        let text = "data: \u{4f60}\u{597d}\n\n".as_bytes();
        let (a, b) = text.split_at(8);
        let mut parser = SseParser::new();
        let mut events = Vec::new();
        parser.feed(a, &mut events).unwrap();
        parser.feed(b, &mut events).unwrap();
        parser.finish(&mut events).unwrap();
        assert_eq!(events[0].data, "你好");
    }

    #[test]
    fn flushes_unterminated_final_event() {
        assert_eq!(data(b"data: tail"), vec!["tail"]);
    }

    #[test]
    fn carries_event_names_and_resets_them() {
        let parsed = events(b"event: response.completed\ndata: {\"x\":1}\n\ndata: plain\n\n");
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].event.as_deref(), Some("response.completed"));
        assert_eq!(parsed[0].data, "{\"x\":1}");
        assert_eq!(parsed[1].event, None);
        assert_eq!(parsed[1].data, "plain");
    }

    #[test]
    fn event_without_data_is_not_dispatched() {
        assert!(events(b"event: ping\n\n").is_empty());
    }
}
