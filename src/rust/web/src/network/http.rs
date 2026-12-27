//! Fetch value types. Bytes are immutable snapshots; consuming an object only
//! disturbs its own body. No transport, V8 handles or JS callbacks live here.
pub mod form_data;
pub mod headers;
use crate::{Object, primitives::binary::Blob};
pub use headers::{Guard, Headers, cursor, next, token};
use url::Url;

/// Diagnostic form: no credentials, query values, fragment, or embedded source.
pub fn diagnostic_url(input: &str) -> String {
    let Ok(mut url) = Url::parse(input) else {
        return "<invalid-url>".into();
    };
    if !matches!(url.scheme(), "http" | "https") {
        return format!("{}:<redacted>", url.scheme());
    }
    let _ = url.set_username("");
    let _ = url.set_password(None);
    let query = url.query().is_some();
    url.set_query(None);
    url.set_fragment(None);
    let mut text = url.to_string();
    if text.len() > 2048 {
        let mut end = 2048;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push_str("<truncated>");
    }
    if query {
        text.push_str("?<redacted>");
    }
    text
}

pub fn resolve(input: &str, base: Option<&str>) -> Result<Url, &'static str> {
    let base = base.and_then(|s| Url::parse(s).ok());
    Url::options()
        .base_url(base.as_ref())
        .parse(input)
        .map_err(|_| "Invalid URL")
}

pub fn method(value: &str) -> Result<String, &'static str> {
    if !token(value) {
        return Err("Invalid request method");
    }
    let upper = value.to_ascii_uppercase();
    match upper.as_str() {
        "CONNECT" | "TRACE" | "TRACK" => Err("Forbidden request method"),
        "GET" | "DELETE" | "HEAD" | "OPTIONS" | "POST" | "PUT" => Ok(upper),
        _ => Ok(value.to_owned()),
    }
}

pub fn blob(bytes: &[u8], mime: &str) -> Blob {
    Blob::from_bytes(bytes.to_vec(), mime)
}

/// Check whether a Content-Type header carries a classic JavaScript MIME essence.
pub fn is_javascript_mime(content_type: &str) -> bool {
    let essence = content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim_ascii()
        .to_ascii_lowercase();
    matches!(
        essence.as_str(),
        "application/javascript"
            | "text/javascript"
            | "text/ecmascript"
            | "application/ecmascript"
            | "application/x-javascript"
            | "application/x-ecmascript"
            | "text/x-javascript"
            | "text/x-ecmascript"
            | "text/jscript"
            | "text/livescript"
            | "text/javascript1.0"
            | "text/javascript1.1"
            | "text/javascript1.2"
            | "text/javascript1.3"
            | "text/javascript1.4"
            | "text/javascript1.5"
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MimeType {
    pub essence: String,
    pub normalized: String,
    pub params: Vec<(String, String)>,
}

impl MimeType {
    pub fn param(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn charset(&self) -> Option<&str> {
        self.param("charset")
    }
}

fn is_http_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

const HTTP_WHITESPACE: [char; 5] = ['\t', '\n', '\x0c', '\r', ' '];

fn trim_http_whitespace(s: &str) -> &str {
    s.trim_matches(HTTP_WHITESPACE)
}

/// Parse a MIME type per MIME Sniffing Standard §4.4.
pub fn parse_mime_type(input: &str) -> Option<MimeType> {
    let trimmed = trim_http_whitespace(input);
    let (ty, rest) = trimmed.split_once('/')?;
    if ty.is_empty() || !ty.bytes().all(is_http_token_byte) {
        return None;
    }
    let (subtype_raw, mut params_raw) = match rest.split_once(';') {
        Some((sub, params)) => (sub, params),
        None => (rest, ""),
    };
    let subtype = subtype_raw.trim_end_matches(HTTP_WHITESPACE);
    if subtype.is_empty() || !subtype.bytes().all(is_http_token_byte) {
        return None;
    }
    let essence = format!(
        "{}/{}",
        ty.to_ascii_lowercase(),
        subtype.to_ascii_lowercase()
    );
    let mut params: Vec<(String, String)> = Vec::new();
    while !params_raw.is_empty() {
        let rest = params_raw.trim_start_matches(HTTP_WHITESPACE);
        let (name_raw, after_name) = match rest.find([';', '=']) {
            Some(pos) => (&rest[..pos], &rest[pos..]),
            None => break,
        };
        if let Some(stripped) = after_name.strip_prefix(';') {
            params_raw = stripped;
            continue;
        }
        let after_eq = &after_name[1..];
        let param_name = name_raw.to_ascii_lowercase();
        let (param_value, next_rest) = if let Some(quoted) = after_eq.strip_prefix('"') {
            let mut val = String::new();
            let mut chars = quoted.char_indices();
            let mut end = quoted.len();
            while let Some((idx, ch)) = chars.next() {
                if ch == '"' {
                    end = idx + 1;
                    break;
                }
                if ch == '\\' {
                    if let Some((_, esc)) = chars.next() {
                        val.push(esc);
                    } else {
                        val.push('\\');
                    }
                } else {
                    val.push(ch);
                }
            }
            let tail = &quoted[end..];
            let next = tail.split_once(';').map_or("", |(_, r)| r);
            (val, next)
        } else {
            let (raw_val, next) = match after_eq.split_once(';') {
                Some((v, r)) => (v, r),
                None => (after_eq, ""),
            };
            let val = raw_val.trim_end_matches(HTTP_WHITESPACE);
            (val.to_owned(), next)
        };
        params_raw = next_rest;
        if param_name.is_empty()
            || !param_name.bytes().all(is_http_token_byte)
            || param_value.is_empty()
            || param_value
                .bytes()
                .any(|b| !(matches!(b, 0x09 | 0x20..=0x7e | 0x80..=0xff)))
        {
            continue;
        }
        if !params.iter().any(|(k, _)| k == &param_name) {
            params.push((param_name, param_value));
        }
    }
    let mut normalized = essence.clone();
    for (k, v) in &params {
        normalized.push(';');
        normalized.push_str(k);
        normalized.push('=');
        if v.bytes().all(is_http_token_byte) {
            normalized.push_str(v);
        } else {
            normalized.push('"');
            for ch in v.chars() {
                if matches!(ch, '"' | '\\') {
                    normalized.push('\\');
                }
                normalized.push(ch);
            }
            normalized.push('"');
        }
    }
    Some(MimeType {
        essence,
        normalized,
        params,
    })
}

/// Parse a `data:[<mime>][;base64],<payload>` URL into `(mime_type, raw_bytes)`.
pub fn parse_data_url(url: &str) -> Option<(String, Vec<u8>)> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let rest = url.strip_prefix("data:")?;
    let (meta, payload) = rest.split_once(',')?;
    let is_base64 = meta.len() >= 7 && meta[meta.len() - 7..].eq_ignore_ascii_case(";base64");
    let mime_part = if is_base64 {
        &meta[..meta.len() - 7]
    } else {
        meta
    };
    let mime_trimmed = trim_http_whitespace(mime_part);
    let mime = if mime_trimmed.is_empty() {
        "text/plain;charset=US-ASCII".to_owned()
    } else if mime_trimmed.starts_with(';') {
        format!("text/plain{mime_trimmed}")
    } else {
        mime_trimmed.to_owned()
    };
    let data = if is_base64 {
        let cleaned: Vec<u8> = payload
            .bytes()
            .filter(|b| !b.is_ascii_whitespace())
            .collect();
        STANDARD.decode(cleaned).ok()?
    } else {
        let bytes = payload.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' {
                let digits = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
                out.push(u8::from_str_radix(digits, 16).ok()?);
                i += 3;
            } else {
                out.push(bytes[i]);
                i += 1;
            }
        }
        out
    };
    Some((mime, data))
}

/// Decode a `data:[<mime>][;base64],<payload>` URL into raw bytes.
pub fn decode_data_url(url: &str) -> Option<Vec<u8>> {
    parse_data_url(url).map(|(_, bytes)| bytes)
}

/// Check whether a Content-Type header carries a JSON MIME essence.
pub fn is_json_mime(content_type: &str) -> bool {
    let Some(parsed) = parse_mime_type(content_type) else {
        return false;
    };
    matches!(parsed.essence.as_str(), "application/json" | "text/json")
        || parsed.essence.ends_with("+json")
}

#[derive(Clone)]
pub struct Request {
    pub url: String,
    pub method: String,
    pub headers: Headers,
    // Once exposed, the Headers wrapper becomes the sole owner of its list.
    // A transport or clone obtains an independent snapshot before submission.
    pub headers_id: Option<u64>,
    pub body: Option<Blob>,
    pub used: bool,
    pub signal: Option<u64>,
    pub mode: &'static str,
    pub credentials: &'static str,
    pub redirect: &'static str,
    pub cache: &'static str,
    pub referrer: String,
    pub referrer_policy: &'static str,
    pub integrity: String,
    pub keepalive: bool,
}
impl Request {
    pub fn new(url: String) -> Self {
        Self {
            url,
            method: "GET".into(),
            headers: Headers::new(Guard::Request),
            headers_id: None,
            body: None,
            used: false,
            signal: None,
            mode: "cors",
            credentials: "same-origin",
            redirect: "follow",
            cache: "default",
            referrer: "about:client".into(),
            referrer_policy: "",
            integrity: String::new(),
            keepalive: false,
        }
    }
    pub fn parse(input: &str, base: Option<&str>) -> Result<Self, &'static str> {
        let url = resolve(input, base)?;
        if !url.username().is_empty() || url.password().is_some() {
            return Err("Request URL contains credentials");
        }
        Ok(Self::new(url.into()))
    }
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.body.is_some() && matches!(self.method.as_str(), "GET" | "HEAD") {
            return Err("GET or HEAD cannot have a request body");
        }
        if self.mode == "navigate" {
            return Err("Invalid request mode");
        }
        if self.mode == "no-cors" && !matches!(self.method.as_str(), "GET" | "POST" | "HEAD") {
            return Err("Invalid no-cors request method");
        }
        if self.cache == "only-if-cached" && self.mode != "same-origin" {
            return Err("only-if-cached requires same-origin mode");
        }
        Ok(())
    }
    pub fn object(self) -> Object {
        Object::new("Request", None, self)
    }
    pub fn object_mut(obj: &mut Object) -> Option<&mut Self> {
        obj.borrow("Request")
    }
    pub fn from_object(obj: &Object) -> Option<&Self> {
        obj.data.downcast_ref()
    }
}

#[derive(Clone)]
pub struct Response {
    pub url: String,
    pub status: u16,
    pub status_text: String,
    pub headers: Headers,
    pub headers_id: Option<u64>,
    pub body: Option<Blob>,
    pub used: bool,
    pub redirected: bool,
    pub kind: &'static str,
}
impl Response {
    pub fn new(status: u16, status_text: String, headers: Headers, body: Option<Blob>) -> Self {
        Self {
            url: String::new(),
            status,
            status_text,
            headers,
            headers_id: None,
            body,
            used: false,
            redirected: false,
            kind: "default",
        }
    }
    pub fn network(
        url: String,
        status: u16,
        status_text: String,
        headers: Vec<(String, String)>,
        body: Blob,
        redirected: bool,
        kind: &'static str,
    ) -> Self {
        let headers = Headers::network(headers);
        let body = (!matches!(status, 0 | 101 | 103 | 204 | 205 | 304)).then_some(body);
        let mut response = Self::new(status, status_text, headers, body);
        response.url = url;
        response.redirected = redirected;
        response.kind = kind;
        response
    }
    pub fn error() -> Object {
        let mut response = Self::new(0, String::new(), Headers::new(Guard::Immutable), None);
        response.kind = "error";
        response.object()
    }
    pub fn object(self) -> Object {
        Object::new("Response", None, self)
    }
    pub fn object_mut(obj: &mut Object) -> Option<&mut Self> {
        obj.borrow("Response")
    }
    pub fn from_object(obj: &Object) -> Option<&Self> {
        obj.data.downcast_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::{decode_data_url, is_json_mime, parse_data_url, parse_mime_type};

    #[test]
    fn decode_data_url_handles_plain_percent_and_base64() {
        assert_eq!(
            decode_data_url("data:text/javascript,window.a%3D1%3B").as_deref(),
            Some(&b"window.a=1;"[..])
        );
        assert_eq!(
            decode_data_url("data:text/javascript;BASE64,d2luZG93LmI9Mjs=").as_deref(),
            Some(&b"window.b=2;"[..])
        );
        assert_eq!(decode_data_url("data:text/plain"), None);
        assert_eq!(decode_data_url("https://example.test/"), None);
    }

    #[test]
    fn parse_data_url_extracts_default_and_explicit_mime() {
        let (mime, bytes) = parse_data_url("data:,hello").unwrap();
        assert_eq!(mime, "text/plain;charset=US-ASCII");
        assert_eq!(bytes, b"hello");

        let (mime, bytes) = parse_data_url("data:;charset=utf-8,hi").unwrap();
        assert_eq!(mime, "text/plain;charset=utf-8");
        assert_eq!(bytes, b"hi");

        let (mime, bytes) = parse_data_url("data:application/json;base64,eyJhIjoxfQ==").unwrap();
        assert_eq!(mime, "application/json");
        assert_eq!(bytes, br#"{"a":1}"#);

        let (mime, bytes) =
            parse_data_url("data:text/javascript;charset=utf-8,export%20const%20x=1;").unwrap();
        assert_eq!(mime, "text/javascript;charset=utf-8");
        assert_eq!(bytes, b"export const x=1;");
    }

    #[test]
    fn is_json_mime_matches_json_essences() {
        assert!(is_json_mime("application/json"));
        assert!(is_json_mime("Application/JSON; charset=utf-8"));
        assert!(is_json_mime("text/json"));
        assert!(is_json_mime("application/ld+json"));
        assert!(!is_json_mime("text/plain"));
        assert!(!is_json_mime("text/javascript"));
        assert!(!is_json_mime("invalid"));
    }

    #[test]
    fn parse_mime_type_normalizes_and_validates() {
        let parsed = parse_mime_type("  Text/Plain ; Charset=ISO-8859-1 ; foo=\"a b\" ").unwrap();
        assert_eq!(parsed.essence, "text/plain");
        assert_eq!(parsed.charset(), Some("ISO-8859-1"));
        assert_eq!(parsed.param("foo"), Some("a b"));
        assert_eq!(
            parsed.normalized,
            "text/plain;charset=ISO-8859-1;foo=\"a b\""
        );
        let multipart = parse_mime_type("multipart/form-data; boundary=\"----abc\"").unwrap();
        assert_eq!(multipart.param("boundary"), Some("----abc"));
        assert_eq!(parse_mime_type("plain"), None);
        assert_eq!(parse_mime_type("not valid/mime"), None);
    }
}
