//! FormData value type, multipart/form-data serialization & parsing, and cursor iteration.
use crate::{Object, primitives::binary::Blob, primitives::values::Mode};

#[derive(Clone)]
pub enum FormValue {
    Text(String),
    File {
        blob: Blob,
        // Blink applies the filename override on extraction, not insertion.
        filename: Option<String>,
        handle: Option<u64>,
    },
}

#[derive(Clone)]
pub struct FormEntry {
    pub name: String,
    pub value: FormValue,
}

#[derive(Clone, Default)]
pub struct FormData {
    entries: Vec<FormEntry>,
}

fn file_entry(blob: &Blob, filename: Option<&str>, handle: Option<u64>) -> FormValue {
    FormValue::File {
        blob: blob.clone(),
        filename: filename.map(str::to_owned),
        handle: if blob.file().is_some() && filename.is_none() {
            handle
        } else {
            None
        },
    }
}

fn normalize_crlf(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                chars.next_if_eq(&'\n');
                out.push_str("\r\n");
            }
            '\n' => out.push_str("\r\n"),
            _ => out.push(ch),
        }
    }
    out
}

fn escape_quoted(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '"' => out.push_str("%22"),
            '\r' => out.push_str("%0D"),
            '\n' => out.push_str("%0A"),
            _ => out.push(ch),
        }
    }
    out
}

fn make_boundary() -> String {
    const ALPHABET: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let raw = crate::primitives::crypto::fill_random(16);
    // Lowercase prefix and alphabet ensure Blob MIME lowercasing leaves the boundary intact.
    let mut out = String::from("----pyv8cformboundary");
    for byte in raw {
        out.push(ALPHABET[usize::from(byte) % ALPHABET.len()] as char);
    }
    out
}

impl FormData {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_entries(entries: Vec<FormEntry>) -> Self {
        Self { entries }
    }

    pub fn object(self) -> Object {
        Object::new("FormData", None, self)
    }

    pub fn from_object(obj: &Object) -> Option<&Self> {
        obj.data.downcast_ref()
    }

    pub fn object_mut(obj: &mut Object) -> Option<&mut Self> {
        obj.borrow("FormData")
    }

    pub fn entries(&self) -> &[FormEntry] {
        &self.entries
    }

    pub fn entries_mut(&mut self) -> &mut [FormEntry] {
        &mut self.entries
    }

    pub fn append_text(&mut self, name: String, value: String) {
        self.entries.push(FormEntry {
            name,
            value: FormValue::Text(value),
        });
    }

    pub fn append_file(
        &mut self,
        name: String,
        blob: &Blob,
        filename: Option<&str>,
        handle: Option<u64>,
    ) {
        self.entries.push(FormEntry {
            name,
            value: file_entry(blob, filename, handle),
        });
    }

    pub fn set_text(&mut self, name: String, value: String) {
        self.set_entry(name, FormValue::Text(value));
    }

    pub fn set_file(
        &mut self,
        name: String,
        blob: &Blob,
        filename: Option<&str>,
        handle: Option<u64>,
    ) {
        self.set_entry(name, file_entry(blob, filename, handle));
    }

    fn set_entry(&mut self, name: String, value: FormValue) {
        if let Some(first) = self.entries.iter().position(|e| e.name == name) {
            self.entries[first].value = value;
            let mut idx = first + 1;
            while idx < self.entries.len() {
                if self.entries[idx].name == name {
                    self.entries.remove(idx);
                } else {
                    idx += 1;
                }
            }
        } else {
            self.entries.push(FormEntry { name, value });
        }
    }

    pub fn delete(&mut self, name: &str) {
        self.entries.retain(|e| e.name != name);
    }

    pub fn has(&self, name: &str) -> bool {
        self.entries.iter().any(|e| e.name == name)
    }

    pub fn serialize_multipart(&self) -> (String, Vec<u8>) {
        let boundary = make_boundary();
        let mut out = Vec::new();
        for entry in &self.entries {
            let name = escape_quoted(&normalize_crlf(&entry.name));
            out.extend_from_slice(b"--");
            out.extend_from_slice(boundary.as_bytes());
            out.extend_from_slice(b"\r\nContent-Disposition: form-data; name=\"");
            out.extend_from_slice(name.as_bytes());
            match &entry.value {
                FormValue::Text(text) => {
                    out.extend_from_slice(b"\"\r\n\r\n");
                    out.extend_from_slice(normalize_crlf(text).as_bytes());
                    out.extend_from_slice(b"\r\n");
                }
                FormValue::File { blob, filename, .. } => {
                    let name = filename
                        .as_deref()
                        .or_else(|| blob.file().map(|f| f.name.as_str()))
                        .unwrap_or("blob");
                    let filename = escape_quoted(name);
                    let mime = if blob.mime().is_empty() {
                        "application/octet-stream"
                    } else {
                        blob.mime()
                    };
                    out.extend_from_slice(b"\"; filename=\"");
                    out.extend_from_slice(filename.as_bytes());
                    out.extend_from_slice(b"\"\r\nContent-Type: ");
                    out.extend_from_slice(mime.as_bytes());
                    out.extend_from_slice(b"\r\n\r\n");
                    out.extend_from_slice(blob.bytes());
                    out.extend_from_slice(b"\r\n");
                }
            }
        }
        out.extend_from_slice(b"--");
        out.extend_from_slice(boundary.as_bytes());
        out.extend_from_slice(b"--\r\n");
        (format!("multipart/form-data; boundary={boundary}"), out)
    }

    pub fn parse_body(bytes: &[u8], content_type: Option<&str>) -> Result<Self, &'static str> {
        let mime = content_type
            .and_then(super::parse_mime_type)
            .ok_or("Invalid Content-Type header")?;
        match mime.essence.as_str() {
            "application/x-www-form-urlencoded" => {
                let entries = form_urlencoded::parse(bytes)
                    .map(|(k, v)| FormEntry {
                        name: k.into_owned(),
                        value: FormValue::Text(v.into_owned()),
                    })
                    .collect();
                Ok(Self { entries })
            }
            "multipart/form-data" => {
                let boundary = mime
                    .param("boundary")
                    .filter(|b| !b.is_empty())
                    .ok_or("Missing multipart boundary")?;
                parse_multipart(bytes, boundary)
            }
            _ => Err("Unsupported Content-Type for FormData"),
        }
    }
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Extract quoted parameters verbatim without percent-decoding, matching Fetch / Chrome 159.
fn parse_disposition(value: &str) -> Result<(String, Option<String>), &'static str> {
    let trimmed = super::trim_http_whitespace(value);
    let (kind, mut rest) = match trimmed.split_once(';') {
        Some((k, r)) => (super::trim_http_whitespace(k), r),
        None => (trimmed, ""),
    };
    if !kind.eq_ignore_ascii_case("form-data") {
        return Err("Invalid Content-Disposition type");
    }
    let mut name = None;
    let mut filename = None;
    while !rest.is_empty() {
        rest = rest.trim_start_matches(super::HTTP_WHITESPACE);
        if rest.is_empty() {
            break;
        }
        let (param_name_raw, after_eq) = match rest.split_once('=') {
            Some((k, v)) => (k, v),
            None => return Err("Invalid Content-Disposition parameter"),
        };
        let param_name = super::trim_http_whitespace(param_name_raw);
        let (param_val, next) = if let Some(quoted) = after_eq.strip_prefix('"') {
            let end = quoted.find('"').ok_or("Unterminated quoted parameter")?;
            let val = quoted[..end].to_owned();
            let tail = &quoted[end + 1..];
            let next = match tail.find(';') {
                Some(idx) => &tail[idx + 1..],
                None => "",
            };
            (val, next)
        } else {
            let (raw, next) = match after_eq.split_once(';') {
                Some((v, r)) => (v, r),
                None => (after_eq, ""),
            };
            (raw.trim_end().to_owned(), next)
        };
        rest = next;
        if param_name.eq_ignore_ascii_case("name") && name.is_none() {
            name = Some(param_val);
        } else if param_name.eq_ignore_ascii_case("filename") && filename.is_none() {
            filename = Some(param_val);
        }
    }
    let name = name.ok_or("Missing form-data field name")?;
    Ok((name, filename))
}

fn parse_multipart(bytes: &[u8], boundary: &str) -> Result<FormData, &'static str> {
    let mut delimiter = Vec::with_capacity(boundary.len() + 2);
    delimiter.extend_from_slice(b"--");
    delimiter.extend_from_slice(boundary.as_bytes());
    let Some(mut pos) = find_bytes(bytes, &delimiter) else {
        return Err("Missing opening multipart boundary");
    };
    pos += delimiter.len();
    let mut entries = Vec::new();
    let mut crlf_delim = Vec::with_capacity(delimiter.len() + 2);
    crlf_delim.extend_from_slice(b"\r\n");
    crlf_delim.extend_from_slice(&delimiter);
    loop {
        if bytes[pos..].starts_with(b"--") {
            return Ok(FormData { entries });
        }
        if !bytes[pos..].starts_with(b"\r\n") {
            return Err("Invalid multipart boundary terminator");
        }
        pos += 2;
        let rest = &bytes[pos..];
        let Some(header_end) = find_bytes(rest, b"\r\n\r\n") else {
            return Err("Invalid multipart part headers");
        };
        let header_bytes = &rest[..header_end];
        let header_text =
            std::str::from_utf8(header_bytes).map_err(|_| "Invalid part header UTF-8")?;
        let mut disposition = None;
        let mut content_type = None;
        for line in header_text.split("\r\n") {
            let (k, v) = line.split_once(':').ok_or("Malformed multipart header")?;
            let k = k.trim();
            if k.eq_ignore_ascii_case("content-disposition") {
                disposition = Some(v);
            } else if k.eq_ignore_ascii_case("content-type") {
                content_type = Some(super::trim_http_whitespace(v));
            }
        }
        let (name, filename) =
            parse_disposition(disposition.ok_or("Missing Content-Disposition")?)?;
        let body_start = pos + header_end + 4;
        let Some(body_rel_end) = find_bytes(&bytes[body_start..], &crlf_delim) else {
            return Err("Missing closing multipart boundary");
        };
        let body = &bytes[body_start..body_start + body_rel_end];
        pos = body_start + body_rel_end + crlf_delim.len();
        let value = match filename {
            Some(fname) => {
                let mime = content_type.unwrap_or("application/octet-stream");
                let blob = Blob::from_bytes(body.to_vec(), mime).as_file(&fname, None);
                FormValue::File {
                    blob,
                    filename: None,
                    handle: None,
                }
            }
            None => FormValue::Text(String::from_utf8_lossy(body).into_owned()),
        };
        entries.push(FormEntry { name, value });
    }
}

struct Cursor {
    mode: Mode,
    index: usize,
}

pub enum FormStep {
    End,
    Key(usize),
    Value(usize),
    Entry(usize),
}

pub fn cursor(mode: Mode) -> Object {
    Object::new("FormData Iterator", None, Cursor { mode, index: 0 })
}

pub fn next_step(source: &Object, cursor: &mut Object) -> Option<FormStep> {
    let data = FormData::from_object(source)?;
    let state: &mut Cursor = cursor.borrow("FormData Iterator")?;
    if state.index >= data.entries.len() {
        return Some(FormStep::End);
    }
    let idx = state.index;
    state.index += 1;
    Some(match state.mode {
        Mode::Keys => FormStep::Key(idx),
        Mode::Values => FormStep::Value(idx),
        Mode::Entries => FormStep::Entry(idx),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_replaces_first_in_place_and_delete_removes_all() {
        let mut fd = FormData::new();
        fd.append_text("k".into(), "1".into());
        fd.append_text("b".into(), "2".into());
        fd.append_text("k".into(), "3".into());
        fd.set_text("k".into(), "updated".into());
        let names: Vec<_> = fd.entries().iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["k", "b"]);
        assert!(matches!(&fd.entries()[0].value, FormValue::Text(v) if v == "updated"));
        fd.delete("k");
        assert!(!fd.has("k"));
        assert_eq!(fd.entries().len(), 1);
    }

    #[test]
    fn multipart_round_trip_escapes_and_does_not_percent_decode() {
        let mut fd = FormData::new();
        fd.append_text("q\"1".into(), "line1\nline2".into());
        let file = Blob::from_bytes(vec![0, 1, 2], "application/octet-stream")
            .as_file("a\"b.bin", Some(1234));
        fd.append_file("f".into(), &file, None, None);
        let (ct, body) = fd.serialize_multipart();
        assert!(ct.starts_with("multipart/form-data; boundary=----pyv8cformboundary"));
        let parsed = FormData::parse_body(&body, Some(&ct)).unwrap();
        assert_eq!(parsed.entries().len(), 2);
        assert_eq!(parsed.entries()[0].name, "q%221");
        assert!(matches!(
            &parsed.entries()[0].value,
            FormValue::Text(v) if v == "line1\r\nline2"
        ));
        match &parsed.entries()[1].value {
            FormValue::File { blob, .. } => {
                assert_eq!(blob.file().unwrap().name, "a%22b.bin");
                assert_eq!(blob.bytes(), &[0, 1, 2]);
            }
            _ => panic!("expected file"),
        }
    }

    #[test]
    fn parse_body_supports_urlencoded_and_rejects_invalid_mime() {
        let fd = FormData::parse_body(
            b"a=1&b=hello+world",
            Some("application/x-www-form-urlencoded; charset=UTF-8"),
        )
        .unwrap();
        assert_eq!(fd.entries().len(), 2);
        assert!(matches!(&fd.entries()[1].value, FormValue::Text(v) if v == "hello world"));
        assert!(FormData::parse_body(b"x", Some("plain")).is_err());
        assert!(FormData::parse_body(b"x", None).is_err());
    }
}
