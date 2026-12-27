//! Fetch header list. Keep the iterable sorted as it changes so cursors only
//! need an index. Set-Cookie is the one header iterated as separate lines.
use crate::{
    Object,
    primitives::values::{Item, Mode},
};

type Result<T> = std::result::Result<T, &'static str>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Guard {
    None,
    Request,
    NoCors,
    Response,
    Immutable,
}

#[derive(Clone)]
pub struct Headers {
    guard: Guard,
    entries: Vec<(String, String)>,
}

pub fn token(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_\x60|~".contains(&b))
}

fn forbidden(name: &str, value: &str) -> bool {
    match name {
        "accept-charset"
        | "accept-encoding"
        | "access-control-request-headers"
        | "access-control-request-method"
        | "connection"
        | "content-length"
        | "cookie"
        | "cookie2"
        | "date"
        | "dnt"
        | "expect"
        | "host"
        | "keep-alive"
        | "origin"
        | "set-cookie"
        | "referer"
        | "te"
        | "trailer"
        | "transfer-encoding"
        | "upgrade"
        | "user-agent"
        | "via" => true,
        "x-http-method" | "x-http-method-override" | "x-method-override" => {
            value.split(',').any(|v| {
                matches!(
                    v.trim_ascii().to_ascii_uppercase().as_str(),
                    "CONNECT" | "TRACE" | "TRACK"
                )
            })
        }
        _ => name.starts_with("proxy-") || name.starts_with("sec-"),
    }
}

// Author-set no-CORS headers are more restricted than a preflight safelist:
// the privileged Range header must be removed after a script mutation.
pub fn no_cors(name: &str, value: &str) -> bool {
    if value.chars().count() > 128 {
        return false;
    }
    match name {
        "accept-language" | "content-language" => value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b" *,-.;=".contains(&c)),
        "accept" | "content-type" => {
            !value
                .bytes()
                .any(|b| (b < 32 && b != 9) || b == 127 || b"\"():<>?@[\\]{}".contains(&b))
                && (name == "accept"
                    || matches!(
                        value
                            .split(';')
                            .next()
                            .unwrap_or_default()
                            .trim_ascii()
                            .to_ascii_lowercase()
                            .as_str(),
                        "application/x-www-form-urlencoded" | "multipart/form-data" | "text/plain"
                    ))
        }
        _ => false,
    }
}

impl Headers {
    pub fn new(guard: Guard) -> Self {
        Self {
            guard,
            entries: Vec::new(),
        }
    }
    pub fn object(self) -> Object {
        Object::new("Headers", None, self)
    }
    pub fn object_mut(obj: &mut Object) -> Option<&mut Self> {
        obj.borrow("Headers")
    }
    pub fn from_object(obj: &Object) -> Option<&Self> {
        obj.data.downcast_ref()
    }
    pub fn network(fields: Vec<(String, String)>) -> Self {
        let mut headers = Self::new(Guard::Response);
        for (key, value) in fields {
            let _ = headers.append(&key, &value);
        }
        headers.freeze();
        headers
    }
    pub fn freeze(&mut self) {
        self.guard = Guard::Immutable;
    }
    pub fn entries(&self) -> &[(String, String)] {
        &self.entries
    }
    pub fn get(&self, name: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
    pub fn cookies(&self) -> impl Iterator<Item = &str> {
        self.entries
            .iter()
            .filter(|(k, _)| k == "set-cookie")
            .map(|(_, v)| v.as_str())
    }
    pub fn append(&mut self, name: &str, value: &str) -> Result<()> {
        self.update(name, Some(value), true)
    }
    pub fn set(&mut self, name: &str, value: &str) -> Result<()> {
        self.update(name, Some(value), false)
    }
    pub fn delete(&mut self, name: &str) -> Result<()> {
        self.update(name, None, false)
    }
    fn update(&mut self, name: &str, value: Option<&str>, append: bool) -> Result<()> {
        if !token(name) {
            return Err("Invalid header name");
        }
        let name = name.to_ascii_lowercase();
        let text = value
            .unwrap_or_default()
            .trim_matches([' ', '\t', '\r', '\n']);
        if text.contains(['\0', '\r', '\n']) {
            return Err("Invalid header value");
        }
        match self.guard {
            Guard::Immutable => return Err("Headers are immutable"),
            Guard::Response if matches!(name.as_str(), "set-cookie" | "set-cookie2") => {
                return Ok(());
            }
            Guard::Request if forbidden(&name, text) => return Ok(()),
            Guard::NoCors => {
                let combined = append
                    .then(|| self.get(&name))
                    .flatten()
                    .map(|old| format!("{old}, {text}"));
                if value.is_some() && !no_cors(&name, combined.as_deref().unwrap_or(text)) {
                    return Ok(());
                }
            }
            _ => {}
        }
        let start = self.entries.partition_point(|(key, _)| key < &name);
        let end = start + self.entries[start..].partition_point(|(key, _)| key == &name);
        if value.is_none() {
            self.entries.drain(start..end);
        } else if start == end || (append && name == "set-cookie") {
            self.entries.insert(end, (name, text.to_owned()));
        } else if append {
            let item = &mut self.entries[start].1;
            item.push_str(", ");
            item.push_str(text);
        } else {
            self.entries[start].1 = text.to_owned();
            self.entries.drain(start + 1..end);
        }
        Ok(())
    }
}

struct Cursor {
    mode: Mode,
    index: usize,
}
pub fn cursor(mode: Mode) -> Object {
    Object::new("Headers Iterator", None, Cursor { mode, index: 0 })
}
pub fn next<'a>(source: &'a Object, iterator: &mut Object) -> Option<Item<'a>> {
    let headers = Headers::from_object(source)?;
    let cursor = iterator.borrow::<Cursor>("Headers Iterator")?;
    let Some((key, value)) = headers.entries.get(cursor.index) else {
        return Some(Item::End);
    };
    cursor.index += 1;
    Some(match cursor.mode {
        Mode::Keys => Item::Single(key),
        Mode::Values => Item::Single(value),
        Mode::Entries => Item::Pair(key, value),
    })
}
