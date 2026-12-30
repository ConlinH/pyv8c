//! WHATWG HTML 9.2.6 Server-Sent Events streaming parser and URL/MIME helpers.
use encoding_rs::{Decoder, UTF_8};

pub const DEFAULT_RETRY_MS: u64 = 3_000;
pub const MAX_EVENT_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseMessage {
    pub event_type: String,
    pub data: String,
    pub last_event_id: String,
}

/// Resolve an EventSource URL relative to `base`, preserving `#fragment` and
/// allowing non-HTTP(S) schemes so callers can fail asynchronously.
pub fn resolve_sse_url(raw: &str, base: Option<&str>) -> Result<String, &'static str> {
    crate::network::http::resolve(raw, base)
        .map(String::from)
        .map_err(|_| "invalid EventSource URL")
}

/// Check whether a `Content-Type` header has essence `text/event-stream`.
pub fn is_event_stream_mime(content_type: &str) -> bool {
    content_type
        .split(';')
        .next()
        .map(str::trim)
        .is_some_and(|essence| essence.eq_ignore_ascii_case("text/event-stream"))
}

pub struct SseParser {
    decoder: Decoder,
    line_buf: String,
    pending_cr: bool,
    data_buf: String,
    event_type: String,
    last_event_id_buf: String,
    last_event_id: String,
    retry_ms: u64,
}

impl Default for SseParser {
    fn default() -> Self {
        Self::new()
    }
}

impl SseParser {
    pub fn new() -> Self {
        Self {
            decoder: UTF_8.new_decoder_with_bom_removal(),
            line_buf: String::new(),
            pending_cr: false,
            data_buf: String::new(),
            event_type: String::new(),
            last_event_id_buf: String::new(),
            last_event_id: String::new(),
            retry_ms: DEFAULT_RETRY_MS,
        }
    }

    pub fn retry_ms(&self) -> u64 {
        self.retry_ms
    }

    pub fn last_event_id(&self) -> &str {
        &self.last_event_id
    }

    /// Reset per-connection parser state before reconnecting, preserving the
    /// committed `last_event_id` and `retry_ms`.
    pub fn reset_connection(&mut self) {
        self.decoder = UTF_8.new_decoder_with_bom_removal();
        self.line_buf.clear();
        self.pending_cr = false;
        self.data_buf.clear();
        self.event_type.clear();
        self.last_event_id_buf.clone_from(&self.last_event_id);
    }

    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<SseMessage>, &'static str> {
        let mut out = Vec::new();
        let mut text = String::new();
        let mut rest = bytes;
        while !rest.is_empty() {
            text.clear();
            let max_utf8 = self
                .decoder
                .max_utf8_buffer_length_without_replacement(rest.len())
                .unwrap_or(rest.len().saturating_mul(3).saturating_add(4));
            let needed = self
                .decoder
                .max_utf8_buffer_length(rest.len())
                .unwrap_or(max_utf8);
            text.reserve(needed);
            let (_, read, _) = self.decoder.decode_to_string(rest, &mut text, false);
            rest = &rest[read..];
            for ch in text.chars() {
                if self.pending_cr {
                    self.pending_cr = false;
                    if ch == '\n' {
                        continue;
                    }
                }
                if ch == '\r' {
                    self.pending_cr = true;
                    self.process_line(&mut out)?;
                } else if ch == '\n' {
                    self.process_line(&mut out)?;
                } else {
                    if self.line_buf.len() + self.data_buf.len() + ch.len_utf8() > MAX_EVENT_BYTES {
                        return Err("EventSource event exceeds size limit");
                    }
                    self.line_buf.push(ch);
                }
            }
            if read == 0 && !rest.is_empty() {
                // Defensive guard against zero progress on unexpected decoder state.
                break;
            }
        }
        Ok(out)
    }

    fn process_line(&mut self, out: &mut Vec<SseMessage>) -> Result<(), &'static str> {
        let line = std::mem::take(&mut self.line_buf);
        if line.is_empty() {
            // HTML 9.2.6: commit lastEventId even when data buffer is empty.
            self.last_event_id.clone_from(&self.last_event_id_buf);
            if self.data_buf.is_empty() {
                self.event_type.clear();
                return Ok(());
            }
            if self.data_buf.ends_with('\n') {
                self.data_buf.pop();
            }
            let event_type = if self.event_type.is_empty() {
                "message".to_owned()
            } else {
                std::mem::take(&mut self.event_type)
            };
            out.push(SseMessage {
                event_type,
                data: std::mem::take(&mut self.data_buf),
                last_event_id: self.last_event_id.clone(),
            });
            return Ok(());
        }
        if line.starts_with(':') {
            return Ok(());
        }
        let (field, value) = match line.split_once(':') {
            Some((field, rest)) => (field, rest.strip_prefix(' ').unwrap_or(rest)),
            None => (line.as_str(), ""),
        };
        match field {
            "event" => {
                self.event_type.clear();
                self.event_type.push_str(value);
            }
            "data" => {
                if self.data_buf.len() + value.len() + 1 > MAX_EVENT_BYTES {
                    return Err("EventSource event exceeds size limit");
                }
                self.data_buf.push_str(value);
                self.data_buf.push('\n');
            }
            "id" => {
                if !value.contains('\0') {
                    self.last_event_id_buf.clear();
                    self.last_event_id_buf.push_str(value);
                }
            }
            "retry" => {
                if !value.is_empty()
                    && value.bytes().all(|b| b.is_ascii_digit())
                    && let Ok(ms) = value.parse::<u64>()
                {
                    self.retry_ms = ms;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_and_mime_helpers() {
        assert_eq!(
            resolve_sse_url("/sse#frag", Some("http://127.0.0.1:8080/page")).unwrap(),
            "http://127.0.0.1:8080/sse#frag"
        );
        assert_eq!(
            resolve_sse_url("ftp://example.com/sse", Some("http://127.0.0.1:8080/")).unwrap(),
            "ftp://example.com/sse"
        );
        assert!(resolve_sse_url("http://[bad", None).is_err());

        assert!(is_event_stream_mime("text/event-stream"));
        assert!(is_event_stream_mime("TEXT/EVENT-STREAM; charset=utf-8"));
        assert!(is_event_stream_mime(
            " text/event-stream ; charset=iso-8859-1"
        ));
        assert!(!is_event_stream_mime("text/plain"));
        assert!(!is_event_stream_mime(""));
    }

    #[test]
    fn bom_only_stripped_once_per_connection() {
        let mut p = SseParser::new();
        let mut msgs = p.push(b"\xef\xbb\xbf").unwrap();
        assert!(msgs.is_empty());
        msgs = p.push(b"\xef\xbb\xbfdata: hi\n\n").unwrap();
        // Second BOM is kept as U+FEFF so line becomes "\u{feff}data: hi" (unknown field).
        assert!(msgs.is_empty());

        p.reset_connection();
        msgs = p.push(b"\xef\xbb\xbfdata: after-reset\n\n").unwrap();
        assert_eq!(
            msgs,
            vec![SseMessage {
                event_type: "message".into(),
                data: "after-reset".into(),
                last_event_id: "".into(),
            }]
        );
    }

    #[test]
    fn split_utf8_and_crlf_across_chunks() {
        let mut p = SseParser::new();
        let rocket = "🚀".as_bytes();
        assert!(p.push(b"data: ").unwrap().is_empty());
        assert!(p.push(&rocket[..2]).unwrap().is_empty());
        assert!(p.push(&rocket[2..]).unwrap().is_empty());
        assert!(p.push(b"\r").unwrap().is_empty());
        assert!(p.push(b"\ndata: second\r").unwrap().is_empty());
        let msgs = p.push(b"\n\r\n").unwrap();
        assert_eq!(
            msgs,
            vec![SseMessage {
                event_type: "message".into(),
                data: "🚀\nsecond".into(),
                last_event_id: "".into(),
            }]
        );
    }

    #[test]
    fn comments_spaces_bare_data_and_custom_event_reset() {
        let mut p = SseParser::new();
        let msgs = p
            .push(
                b": comment\n\
                  event: custom\n\
                  data: hello\n\
                  data:  two spaces\n\
                  unknown: ignored\n\
                  \n\
                  data\n\
                  \n",
            )
            .unwrap();
        assert_eq!(
            msgs,
            vec![
                SseMessage {
                    event_type: "custom".into(),
                    data: "hello\n two spaces".into(),
                    last_event_id: "".into(),
                },
                SseMessage {
                    event_type: "message".into(),
                    data: "".into(),
                    last_event_id: "".into(),
                },
            ]
        );
    }

    #[test]
    fn id_rules_and_reset_discarding_uncommitted_id() {
        let mut p = SseParser::new();
        let msgs = p
            .push(
                b"id: 1\n\
                  data: a\n\
                  \n\
                  id: bad\0id\n\
                  data: b\n\
                  \n\
                  id: 3\n\
                  \n\
                  data: c\n\
                  \n\
                  id: uncommitted\n\
                  data: partial",
            )
            .unwrap();
        assert_eq!(
            msgs,
            vec![
                SseMessage {
                    event_type: "message".into(),
                    data: "a".into(),
                    last_event_id: "1".into(),
                },
                SseMessage {
                    event_type: "message".into(),
                    data: "b".into(),
                    last_event_id: "1".into(),
                },
                SseMessage {
                    event_type: "message".into(),
                    data: "c".into(),
                    last_event_id: "3".into(),
                },
            ]
        );
        assert_eq!(p.last_event_id(), "3");
        p.reset_connection();
        let after = p.push(b"data: d\n\n").unwrap();
        assert_eq!(after[0].last_event_id, "3");
    }

    #[test]
    fn retry_parsing_accepts_ascii_digits_only() {
        let mut p = SseParser::new();
        assert_eq!(p.retry_ms(), DEFAULT_RETRY_MS);
        p.push(b"retry: 250\n\n").unwrap();
        assert_eq!(p.retry_ms(), 250);
        p.push(b"retry: bad\nretry: -1\nretry: 100ms\nretry: \n\n")
            .unwrap();
        assert_eq!(p.retry_ms(), 250);
        p.push(b"retry: 0\n\n").unwrap();
        assert_eq!(p.retry_ms(), 0);
    }

    #[test]
    fn max_event_bytes_enforced() {
        let mut p = SseParser::new();
        let big = vec![b'a'; MAX_EVENT_BYTES + 1];
        assert!(p.push(&big).is_err());
    }
}
