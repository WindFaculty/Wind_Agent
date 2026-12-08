//! Incremental Server-Sent Events framing: LF or CRLF line endings, `data:`
//! fields, comments and multi-line events.

use crate::error::ChatError;

#[derive(Default)]
pub struct SseParser {
    buf: Vec<u8>,
    data: Vec<String>,
}

impl SseParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed raw bytes; completed events are appended to `out` as their
    /// `data` lines joined with `\n`.
    pub fn feed(&mut self, chunk: &[u8], out: &mut Vec<String>) -> Result<(), ChatError> {
        self.buf.extend_from_slice(chunk);
        while let Some(pos) = self.buf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=pos).collect();
            self.line(&line[..line.len() - 1], out)?;
        }
        Ok(())
    }

    /// Flush a final line/event that EOF left without a terminator.
    pub fn finish(&mut self, out: &mut Vec<String>) -> Result<(), ChatError> {
        if !self.buf.is_empty() {
            let line = std::mem::take(&mut self.buf);
            self.line(&line, out)?;
        }
        if !self.data.is_empty() {
            out.push(std::mem::take(&mut self.data).join("\n"));
        }
        Ok(())
    }

    fn line(&mut self, line: &[u8], out: &mut Vec<String>) -> Result<(), ChatError> {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() {
            if !self.data.is_empty() {
                out.push(std::mem::take(&mut self.data).join("\n"));
            }
            return Ok(());
        }
        let text = std::str::from_utf8(line)
            .map_err(|_| ChatError::Protocol("invalid UTF-8 in SSE stream".into()))?;
        let (field, value) = match text.find(':') {
            Some(i) => (&text[..i], &text[i + 1..]),
            None => (text, ""),
        };
        if field == "data" {
            self.data
                .push(value.strip_prefix(' ').unwrap_or(value).to_string());
        }
        // `:` comments, `event:`, `id:` and `retry:` carry nothing we need.
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed_all(input: &[u8]) -> Vec<String> {
        let mut parser = SseParser::new();
        let mut events = Vec::new();
        parser.feed(input, &mut events).unwrap();
        parser.finish(&mut events).unwrap();
        events
    }

    #[test]
    fn parses_lf_and_crlf() {
        assert_eq!(feed_all(b"data: a\n\ndata: b\r\n\r\n"), vec!["a", "b"]);
    }

    #[test]
    fn keeps_alive_comments_are_ignored() {
        assert_eq!(feed_all(b": ping\r\n\r\ndata: x\r\n\r\n"), vec!["x"]);
    }

    #[test]
    fn joins_multiple_data_lines_with_newline() {
        assert_eq!(
            feed_all(b"data: line1\ndata: line2\n\n"),
            vec!["line1\nline2"]
        );
    }

    #[test]
    fn handles_chunks_split_anywhere() {
        let mut parser = SseParser::new();
        let mut events = Vec::new();
        for byte in b"data: hel\r\n\r\ndata: lo\r\n\r\n" {
            parser.feed(&[*byte], &mut events).unwrap();
        }
        parser.finish(&mut events).unwrap();
        assert_eq!(events, vec!["hel", "lo"]);
    }

    #[test]
    fn handles_split_utf8_codepoint() {
        let text = "data: \u{4f60}\u{597d}\n\n".as_bytes();
        let (a, b) = text.split_at(8); // inside the 3-byte '你'
        let mut parser = SseParser::new();
        let mut events = Vec::new();
        parser.feed(a, &mut events).unwrap();
        parser.feed(b, &mut events).unwrap();
        parser.finish(&mut events).unwrap();
        assert_eq!(events, vec!["你好"]);
    }

    #[test]
    fn flushes_unterminated_final_event() {
        assert_eq!(feed_all(b"data: tail"), vec!["tail"]);
    }
}
