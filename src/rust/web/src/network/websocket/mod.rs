//! Pure-Rust RFC 6455 WebSocket URL/protocol validation, handshake helpers, and framing.
mod frame;
#[cfg(test)]
mod tests;
pub use frame::{
    DecodeError, DecodedEvent, FrameDecoder, Opcode, encode_client_frame, encode_close_payload,
    parse_close_payload,
};

use crate::primitives::crypto::{fill_random, sha1};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use url::Url;

pub const MAX_MESSAGE_SIZE: usize = 64 * 1024 * 1024;
/// Per socket; account for empty messages as well as payload memory.
pub const MAX_PENDING_SENDS: usize = 4096;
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
