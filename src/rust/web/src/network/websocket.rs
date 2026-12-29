//! Pure-Rust RFC 6455 WebSocket URL/protocol validation, handshake helpers, and framing.
use crate::primitives::crypto::{fill_random, sha1};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use url::Url;

pub const MAX_MESSAGE_SIZE: usize = 64 * 1024 * 1024;
pub const MAX_CONTROL_PAYLOAD: usize = 125;
pub const MAX_CLOSE_REASON_BYTES: usize = 123;
const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedWsUrl {
    pub ws_url: String,
    pub http_url: String,
    pub origin: String,
}

/// Web IDL `[Clamp] unsigned short`.
pub fn clamp_u16(n: f64) -> u16 {
    if n.is_nan() {
        return 0;
    }
    n.clamp(0.0, f64::from(u16::MAX)).round_ties_even() as u16
}

/// Web IDL `unsigned short` (modulo 2^16).
pub fn to_u16(n: f64) -> u16 {
    if !n.is_finite() || n == 0.0 {
        return 0;
    }
    n.trunc().rem_euclid(65536.0) as u16
}

/// Resolve and validate a WebSocket URL per WHATWG WebSockets spec.
pub fn resolve_ws_url(raw: &str, base: Option<&str>) -> Result<ResolvedWsUrl, &'static str> {
    let parsed = match base {
        Some(base) => match Url::parse(base) {
            Ok(base_url) => base_url.join(raw),
            Err(_) => Url::parse(raw),
        },
        None => Url::parse(raw),
    }
    .map_err(|_| "SyntaxError")?;

    if parsed.fragment().is_some() || !parsed.has_host() {
        return Err("SyntaxError");
    }

    let (ws_scheme, http_scheme) = match parsed.scheme() {
        "ws" | "http" => ("ws", "http"),
        "wss" | "https" => ("wss", "https"),
        _ => return Err("SyntaxError"),
    };

    let raw_serialized = parsed.as_str();
    let rest = raw_serialized
        .split_once(':')
        .map(|(_, after)| after)
        .ok_or("SyntaxError")?;
    let ws_url = format!("{ws_scheme}:{rest}");
    let http_url = format!("{http_scheme}:{rest}");

    // Re-parse as ws/wss so default ports (80/443) are normalized cleanly.
    let normalized = Url::parse(&ws_url).map_err(|_| "SyntaxError")?;
    let http_normalized = Url::parse(&http_url).map_err(|_| "SyntaxError")?;
    let host = normalized.host_str().ok_or("SyntaxError")?;
    let origin = match normalized.port() {
        Some(port) => format!("{ws_scheme}://{host}:{port}"),
        None => format!("{ws_scheme}://{host}"),
    };

    Ok(ResolvedWsUrl {
        ws_url: normalized.into(),
        http_url: http_normalized.into(),
        origin,
    })
}

fn is_token_byte(b: u8) -> bool {
    (0x21..=0x7E).contains(&b)
        && !matches!(
            b,
            b'(' | b')'
                | b'<'
                | b'>'
                | b'@'
                | b','
                | b';'
                | b':'
                | b'\\'
                | b'"'
                | b'/'
                | b'['
                | b']'
                | b'?'
                | b'='
                | b'{'
                | b'}'
        )
}

/// Validate WebSocket subprotocol list: non-empty RFC 6455 tokens, no duplicates.
pub fn validate_protocols(protocols: &[String]) -> Result<Vec<String>, &'static str> {
    let mut out = Vec::with_capacity(protocols.len());
    for proto in protocols {
        if proto.is_empty() || !proto.bytes().all(is_token_byte) {
            return Err("SyntaxError");
        }
        if out.iter().any(|existing: &String| existing == proto) {
            return Err("SyntaxError");
        }
        out.push(proto.clone());
    }
    Ok(out)
}

/// Validate `WebSocket.close(code, reason)` arguments per spec order.
pub fn validate_close_args(
    code: Option<u16>,
    reason: Option<&str>,
) -> Result<(Option<u16>, String), (&'static str, &'static str)> {
    if let Some(c) = code
        && c != 1000
        && !(3000..=4999).contains(&c)
    {
        return Err((
            "InvalidAccessError",
            "The code must be either 1000, or between 3000 and 4999.",
        ));
    }
    let text = reason.unwrap_or("");
    if text.len() > MAX_CLOSE_REASON_BYTES {
        return Err((
            "SyntaxError",
            "The message must not be greater than 123 bytes.",
        ));
    }
    Ok((code, text.to_owned()))
}

pub fn generate_key() -> String {
    STANDARD.encode(fill_random(16))
}

pub fn accept_key(client_key: &str) -> String {
    let mut input = String::with_capacity(client_key.len() + WS_GUID.len());
    input.push_str(client_key);
    input.push_str(WS_GUID);
    STANDARD.encode(sha1(input.as_bytes()))
}

pub fn mask_key() -> [u8; 4] {
    let bytes = fill_random(4);
    [bytes[0], bytes[1], bytes[2], bytes[3]]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Opcode {
    Continuation = 0,
    Text = 1,
    Binary = 2,
    Close = 8,
    Ping = 9,
    Pong = 10,
}

/// Encode a single FIN=1, MASK=1 client frame.
pub fn encode_client_frame(opcode: Opcode, payload: &[u8], mask: [u8; 4]) -> Vec<u8> {
    let len = payload.len();
    let header_len = if len < 126 {
        6
    } else if len <= u16::MAX as usize {
        8
    } else {
        14
    };
    let mut out = Vec::with_capacity(header_len + len);
    out.push(0x80 | (opcode as u8));
    if len < 126 {
        out.push(0x80 | (len as u8));
    } else if len <= u16::MAX as usize {
        out.push(0x80 | 126);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(0x80 | 127);
        out.extend_from_slice(&(len as u64).to_be_bytes());
    }
    out.extend_from_slice(&mask);
    out.extend(payload.iter().enumerate().map(|(i, &b)| b ^ mask[i & 3]));
    out
}

pub fn encode_close_payload(code: Option<u16>, reason: &str) -> Vec<u8> {
    let Some(code) = code else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(2 + reason.len());
    out.extend_from_slice(&code.to_be_bytes());
    out.extend_from_slice(reason.as_bytes());
    out
}

pub fn parse_close_payload(payload: &[u8]) -> Result<(u16, String), DecodeError> {
    if payload.is_empty() {
        return Ok((1005, String::new()));
    }
    if payload.len() == 1 {
        return Err(DecodeError::Protocol);
    }
    let code = u16::from_be_bytes([payload[0], payload[1]]);
    if code < 1000
        || matches!(code, 1004 | 1005 | 1006 | 1015)
        || (1016..=2999).contains(&code)
        || code >= 5000
    {
        return Err(DecodeError::Protocol);
    }
    let reason = std::str::from_utf8(&payload[2..])
        .map_err(|_| DecodeError::InvalidUtf8)?
        .to_owned();
    Ok((code, reason))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecodedEvent {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Close(u16, String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeError {
    Protocol,
    InvalidUtf8,
    TooLarge,
}

#[derive(Default)]
pub struct FrameDecoder {
    buf: Vec<u8>,
    frag_opcode: Option<Opcode>,
    frag_buf: Vec<u8>,
}

impl FrameDecoder {
    pub fn push(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
    }

    pub fn next_event(&mut self) -> Result<Option<DecodedEvent>, DecodeError> {
        loop {
            if self.buf.len() < 2 {
                return Ok(None);
            }
            let b0 = self.buf[0];
            let b1 = self.buf[1];
            let fin = b0 & 0x80 != 0;
            let rsv = b0 & 0x70;
            let op_raw = b0 & 0x0F;
            let masked = b1 & 0x80 != 0;
            let len7 = b1 & 0x7F;

            if rsv != 0 || masked {
                return Err(DecodeError::Protocol);
            }
            let opcode = match op_raw {
                0 => Opcode::Continuation,
                1 => Opcode::Text,
                2 => Opcode::Binary,
                8 => Opcode::Close,
                9 => Opcode::Ping,
                10 => Opcode::Pong,
                _ => return Err(DecodeError::Protocol),
            };
            let is_control = matches!(opcode, Opcode::Close | Opcode::Ping | Opcode::Pong);
            if is_control && !fin {
                return Err(DecodeError::Protocol);
            }

            let (header_len, payload_len) = match len7 {
                0..=125 => (2usize, usize::from(len7)),
                126 => {
                    if self.buf.len() < 4 {
                        return Ok(None);
                    }
                    let n = u16::from_be_bytes([self.buf[2], self.buf[3]]);
                    if n < 126 {
                        return Err(DecodeError::Protocol);
                    }
                    (4, usize::from(n))
                }
                127 => {
                    if self.buf.len() < 10 {
                        return Ok(None);
                    }
                    let n = u64::from_be_bytes(self.buf[2..10].try_into().unwrap());
                    if n & (1 << 63) != 0 || n <= u16::MAX as u64 {
                        return Err(DecodeError::Protocol);
                    }
                    let Ok(len) = usize::try_from(n) else {
                        return Err(DecodeError::TooLarge);
                    };
                    (10, len)
                }
                _ => unreachable!(),
            };

            if is_control && payload_len > MAX_CONTROL_PAYLOAD {
                return Err(DecodeError::Protocol);
            }
            if payload_len > MAX_MESSAGE_SIZE {
                return Err(DecodeError::TooLarge);
            }
            let Some(total) = header_len.checked_add(payload_len) else {
                return Err(DecodeError::TooLarge);
            };
            if self.buf.len() < total {
                return Ok(None);
            }
            let payload = self.buf[header_len..total].to_vec();
            self.buf.drain(..total);

            match opcode {
                Opcode::Ping => return Ok(Some(DecodedEvent::Ping(payload))),
                Opcode::Pong => return Ok(Some(DecodedEvent::Pong(payload))),
                Opcode::Close => {
                    let (code, reason) = parse_close_payload(&payload)?;
                    return Ok(Some(DecodedEvent::Close(code, reason)));
                }
                Opcode::Text | Opcode::Binary => {
                    if self.frag_opcode.is_some() {
                        return Err(DecodeError::Protocol);
                    }
                    if fin {
                        return Ok(Some(Self::finish_data(opcode, payload)?));
                    }
                    self.frag_opcode = Some(opcode);
                    self.frag_buf = payload;
                }
                Opcode::Continuation => {
                    let Some(active) = self.frag_opcode else {
                        return Err(DecodeError::Protocol);
                    };
                    if self
                        .frag_buf
                        .len()
                        .checked_add(payload.len())
                        .is_none_or(|n| n > MAX_MESSAGE_SIZE)
                    {
                        return Err(DecodeError::TooLarge);
                    }
                    self.frag_buf.extend_from_slice(&payload);
                    if fin {
                        self.frag_opcode = None;
                        let full = std::mem::take(&mut self.frag_buf);
                        return Ok(Some(Self::finish_data(active, full)?));
                    }
                }
            }
        }
    }

    fn finish_data(opcode: Opcode, bytes: Vec<u8>) -> Result<DecodedEvent, DecodeError> {
        match opcode {
            Opcode::Text => {
                let text = String::from_utf8(bytes).map_err(|_| DecodeError::InvalidUtf8)?;
                Ok(DecodedEvent::Text(text))
            }
            Opcode::Binary => Ok(DecodedEvent::Binary(bytes)),
            _ => unreachable!(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server_frame(fin: bool, opcode: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.push((if fin { 0x80 } else { 0 }) | opcode);
        let len = payload.len();
        if len < 126 {
            out.push(len as u8);
        } else if len <= u16::MAX as usize {
            out.push(126);
            out.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            out.push(127);
            out.extend_from_slice(&(len as u64).to_be_bytes());
        }
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn url_resolution_and_validation() {
        let r = resolve_ws_url("http://127.0.0.1:8080/echo?a=1", None).unwrap();
        assert_eq!(r.ws_url, "ws://127.0.0.1:8080/echo?a=1");
        assert_eq!(r.http_url, "http://127.0.0.1:8080/echo?a=1");
        assert_eq!(r.origin, "ws://127.0.0.1:8080");

        let s = resolve_ws_url("https://example.com:443/chat", None).unwrap();
        assert_eq!(s.ws_url, "wss://example.com/chat");
        assert_eq!(s.http_url, "https://example.com/chat");
        assert_eq!(s.origin, "wss://example.com");

        let rel = resolve_ws_url("/ws", Some("https://example.com/app/page")).unwrap();
        assert_eq!(rel.ws_url, "wss://example.com/ws");
        assert_eq!(rel.origin, "wss://example.com");

        assert!(resolve_ws_url("ftp://example.com/", None).is_err());
        assert!(resolve_ws_url("ws://example.com/a#frag", None).is_err());
        assert!(resolve_ws_url("ws://example.com/a#", None).is_err());
        assert!(resolve_ws_url("http://[invalid", None).is_err());
    }

    #[test]
    fn protocols_close_args_and_numeric_conversions() {
        assert_eq!(
            validate_protocols(&["foo".into(), "chat.v1".into()]).unwrap(),
            vec!["foo", "chat.v1"]
        );
        assert!(validate_protocols(&["".into()]).is_err());
        assert!(validate_protocols(&["a b".into()]).is_err());
        assert!(validate_protocols(&["a,b".into()]).is_err());
        assert!(validate_protocols(&["dup".into(), "dup".into()]).is_err());

        assert!(validate_close_args(None, None).is_ok());
        assert!(validate_close_args(Some(1000), Some(&"a".repeat(123))).is_ok());
        assert!(validate_close_args(Some(3000), None).is_ok());
        assert!(validate_close_args(Some(4999), None).is_ok());
        assert_eq!(
            validate_close_args(Some(1001), None).unwrap_err().0,
            "InvalidAccessError"
        );
        assert_eq!(
            validate_close_args(Some(2999), None).unwrap_err().0,
            "InvalidAccessError"
        );
        assert_eq!(
            validate_close_args(Some(5000), None).unwrap_err().0,
            "InvalidAccessError"
        );
        assert_eq!(
            validate_close_args(Some(1000), Some(&"a".repeat(124)))
                .unwrap_err()
                .0,
            "SyntaxError"
        );
        assert_eq!(
            validate_close_args(Some(1000), Some(&"\u{00e9}".repeat(62)))
                .unwrap_err()
                .0,
            "SyntaxError"
        );

        assert_eq!(clamp_u16(-1.0), 0);
        assert_eq!(clamp_u16(f64::NAN), 0);
        assert_eq!(clamp_u16(70000.0), 65535);
        assert_eq!(clamp_u16(2.5), 2);
        assert_eq!(clamp_u16(3.5), 4);
        assert_eq!(to_u16(70000.0), 4464);
        assert_eq!(to_u16(-1.0), 65535);
        assert_eq!(to_u16(f64::INFINITY), 0);
    }

    #[test]
    fn rfc6455_accept_key_and_framing() {
        assert_eq!(
            accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
        let key = generate_key();
        assert_eq!(STANDARD.decode(&key).unwrap().len(), 16);

        let mask = [0x37, 0xfa, 0x21, 0x3d];
        let frame = encode_client_frame(Opcode::Text, b"Hello", mask);
        assert_eq!(frame[0], 0x81);
        assert_eq!(frame[1], 0x85);
        assert_eq!(&frame[2..6], &mask);
        let unmasked: Vec<u8> = frame[6..]
            .iter()
            .enumerate()
            .map(|(i, &b)| b ^ mask[i & 3])
            .collect();
        assert_eq!(unmasked, b"Hello");

        let mut dec = FrameDecoder::default();
        dec.push(&server_frame(false, 1, b"Hel"));
        dec.push(&server_frame(true, 9, b"pg"));
        dec.push(&server_frame(true, 0, b"lo"));
        assert_eq!(
            dec.next_event().unwrap(),
            Some(DecodedEvent::Ping(b"pg".to_vec()))
        );
        assert_eq!(
            dec.next_event().unwrap(),
            Some(DecodedEvent::Text("Hello".into()))
        );
        assert_eq!(dec.next_event().unwrap(), None);

        // Masked server frame is a protocol error.
        let mut bad = FrameDecoder::default();
        bad.push(&[0x81, 0x80, 1, 2, 3, 4]);
        assert_eq!(bad.next_event(), Err(DecodeError::Protocol));

        // Invalid UTF-8 text frame fails.
        let mut bad_utf8 = FrameDecoder::default();
        bad_utf8.push(&server_frame(true, 1, &[0xFF, 0xFE]));
        assert_eq!(bad_utf8.next_event(), Err(DecodeError::InvalidUtf8));

        // Close payload rules.
        assert_eq!(parse_close_payload(&[]).unwrap(), (1005, String::new()));
        assert_eq!(parse_close_payload(&[0x03]), Err(DecodeError::Protocol));
        assert_eq!(
            parse_close_payload(&encode_close_payload(Some(1000), "ok")).unwrap(),
            (1000, "ok".into())
        );
        assert_eq!(
            parse_close_payload(&1006u16.to_be_bytes()),
            Err(DecodeError::Protocol)
        );
    }
}
