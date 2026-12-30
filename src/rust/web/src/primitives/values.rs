//! URL owns its serialized query. Only the first searchParams read needs to
//! materialize a live list. Handles link the two objects without Rust roots.
use crate::{Object, primitives::binary::Blob};
use std::{borrow::Cow, collections::HashMap};
use url::{Url, quirks};

pub struct Address {
    url: Url,
    pub params: Option<u64>,
    // KURL accepts escaped spaces in special hosts; url::Url rejects them.
    // Used only by hyperlink reflection, never by transport or URL objects.
    reflected_host: Option<String>,
}

impl Address {
    pub fn parse(input: &str, base: Option<&str>) -> Result<Self, &'static str> {
        let base = base
            .map(Url::parse)
            .transpose()
            .map_err(|_| "Invalid base URL")?;
        let url = Url::options()
            .base_url(base.as_ref())
            .parse(input)
            .map_err(|_| "Invalid URL")?;
        Ok(Self {
            url,
            params: None,
            reflected_host: None,
        })
    }

    pub(crate) fn anchor(raw: &str, base: &str) -> Option<Self> {
        let raw = raw.trim_matches(|c: char| c <= ' ');
        #[cfg(windows)]
        if let [drive, b':', ..] = raw.as_bytes()
            && drive.is_ascii_alphabetic()
        {
            let path = &raw[2..];
            let separator = if path.starts_with(['/', '\\']) {
                ""
            } else {
                "/"
            };
            return Self::parse(
                &format!(
                    "file:///{drive}:{separator}{path}",
                    drive = drive.to_ascii_uppercase() as char
                ),
                None,
            )
            .ok();
        }
        if let Ok(addr) = Self::parse(raw, Some(base)) {
            return Some(addr);
        }
        let (scheme, rest) = raw.split_once("//")?;
        if !scheme.is_empty() && !scheme.ends_with(':') {
            return None;
        }
        let authority = rest.split(['/', '?', '#', '\\']).next()?;
        let host_port = authority.rsplit('@').next()?;
        let host = host_port.split(':').next()?;
        let (safe, reflected) = Self::space_host(host)?;
        let start = scheme.len() + 2 + authority.len() - host_port.len();
        let mut normalized = raw.to_owned();
        normalized.replace_range(start..start + host.len(), &safe);
        let mut addr = Self::parse(&normalized, Some(base)).ok()?;
        addr.reflected_host = Some(reflected);
        Some(addr)
    }

    fn space_host(host: &str) -> Option<(String, String)> {
        let host = host.replace("%20", " ");
        if !host.contains(' ') {
            return None;
        }
        let labels = host
            .split(' ')
            .map(|part| {
                if part.is_empty() {
                    return Some(String::new());
                }
                match url::Host::parse(part).ok()? {
                    url::Host::Domain(name) => Some(name),
                    _ => Some(part.to_owned()),
                }
            })
            .collect::<Option<Vec<_>>>()?;
        Some((labels.join("-"), labels.join("%20")))
    }

    pub fn object(self) -> Object {
        Object::new("URL", None, self)
    }

    pub fn from_object(obj: &mut Object) -> Option<&mut Self> {
        obj.borrow("URL")
    }

    pub fn search_params(&self, owner: u64) -> Object {
        Params {
            owner: Some(owner),
            pairs: self.url.query_pairs().into_owned().collect(),
        }
        .object()
    }

    pub fn read(&self, key: &str) -> Option<Vec<u16>> {
        let component = self.component(key)?;
        // UTF-8 byte length bounds the number of UTF-16 units. Encode directly
        // into a single allocation, including for non-ASCII opaque URLs.
        let mut text = Vec::with_capacity(component.len());
        text.extend(component.encode_utf16());
        Some(text)
    }

    pub(crate) fn component(&self, key: &str) -> Option<Cow<'_, str>> {
        let url = &self.url;
        if let Some(host) = &self.reflected_host {
            use url::Position::{AfterHost, BeforeHost};
            match key {
                "href" | "toString" => {
                    return Some(Cow::Owned(format!(
                        "{}{host}{}",
                        &url[..BeforeHost],
                        &url[AfterHost..]
                    )));
                }
                "hostname" => return Some(Cow::Borrowed(host)),
                "host" => {
                    return Some(Cow::Owned(format!(
                        "{host}{}",
                        &url[AfterHost..url::Position::AfterPort]
                    )));
                }
                "origin" if url.scheme() != "file" => {
                    return Some(Cow::Owned(format!(
                        "{}://{}",
                        url.scheme(),
                        self.component("host")?
                    )));
                }
                _ => {}
            }
        }
        let text = match key {
            "href" | "toString" | "toJSON" => quirks::href(url),
            "origin" if url.scheme() == "file" => "file://",
            "origin" => return Some(Cow::Owned(quirks::origin(url))),
            "protocol" => quirks::protocol(url),
            "username" => quirks::username(url),
            "password" => quirks::password(url),
            "host" => quirks::host(url),
            "hostname" => quirks::hostname(url),
            "port" => quirks::port(url),
            "pathname" => quirks::pathname(url),
            "search" => quirks::search(url),
            "hash" => quirks::hash(url),
            _ => return None,
        };
        Some(Cow::Borrowed(text))
    }

    // Blink's URLUtils setters may write the serialized URL even when the
    // component itself did not change. Opaque paths and protected hosts skip it.
    pub(crate) fn write_anchor(&mut self, key: &str, value: &str) -> Option<String> {
        let url = &self.url;
        if matches!(key, "host" | "hostname" | "port" | "pathname") && url.cannot_be_a_base() {
            return None;
        }
        if matches!(key, "host" | "hostname")
            && value.is_empty()
            && (!url.username().is_empty()
                || url.password().is_some()
                || url.port().is_some()
                || matches!(url.scheme(), "http" | "https" | "ftp" | "ws" | "wss"))
        {
            return None;
        }
        if matches!(key, "hostname" | "host") {
            let name = value.split(':').next()?;
            let space = Self::space_host(name);
            let normalized = space
                .as_ref()
                .map(|(host, _)| format!("{host}{}", &value[name.len()..]));
            let input = normalized.as_deref().unwrap_or(value);
            let applied = if key == "host" {
                quirks::set_host(&mut self.url, input)
            } else {
                quirks::set_hostname(&mut self.url, input)
            };
            if applied.is_ok() {
                self.reflected_host = space.map(|(_, host)| host);
            }
        } else {
            self.write(key, value, None).ok()?;
        }
        Some(self.component("href")?.into_owned())
    }

    pub fn write(
        &mut self,
        key: &str,
        value: &str,
        params: Option<&mut Params>,
    ) -> Result<(), &'static str> {
        let url = &mut self.url;
        // Component setter failures are silent. An invalid href throws and
        // leaves both the original address and its searchParams untouched.
        match key {
            "protocol" => {
                let _ = quirks::set_protocol(url, value);
            }
            "username" => {
                let _ = quirks::set_username(url, value);
            }
            "password" => {
                let _ = quirks::set_password(url, value);
            }
            "host" => {
                let _ = quirks::set_host(url, value);
            }
            "hostname" => {
                let _ = quirks::set_hostname(url, value);
            }
            "port" => {
                let _ = quirks::set_port(url, value);
            }
            "href" => {
                quirks::set_href(url, value).map_err(|_| "Invalid URL")?;
                if let Some(params) = params {
                    params.pairs = url.query_pairs().into_owned().collect();
                }
            }
            "search" => {
                quirks::set_search(url, value);
                if let Some(params) = params {
                    params.pairs = parse_query(value);
                }
            }
            "pathname" => quirks::set_pathname(url, value),
            "hash" => quirks::set_hash(url, value),
            _ => return Err("Invalid URL component"),
        }
        Ok(())
    }

    pub fn update_query(&mut self, params: &Params) {
        let query = params.serialize();
        self.url.set_query((!query.is_empty()).then_some(&query));
    }
}

type Pairs = Vec<(String, String)>;

fn parse_query(value: &str) -> Pairs {
    let query = value.strip_prefix('?').unwrap_or(value);
    form_urlencoded::parse(query.as_bytes())
        .into_owned()
        .collect()
}

pub struct Params {
    pub owner: Option<u64>,
    pairs: Pairs,
}

impl Params {
    pub fn from_query(query: &str) -> Self {
        Self::from_pairs(parse_query(query))
    }

    pub fn from_pairs(pairs: Pairs) -> Self {
        Self { owner: None, pairs }
    }

    pub fn object(self) -> Object {
        Object::new("URLSearchParams", None, self)
    }

    pub fn from_object(obj: &mut Object) -> Option<&mut Self> {
        obj.borrow("URLSearchParams")
    }

    pub fn size(&self) -> usize {
        self.pairs.len()
    }

    pub fn serialize(&self) -> String {
        form_urlencoded::Serializer::new(String::new())
            .extend_pairs(&self.pairs)
            .finish()
    }

    pub fn values<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a String> {
        self.pairs
            .iter()
            .filter_map(move |(key, value)| (key == name).then_some(value))
    }

    pub fn append(&mut self, name: String, value: String) {
        self.pairs.push((name, value));
    }

    pub fn delete(&mut self, name: &str, value: Option<&str>) {
        self.pairs
            .retain(|(key, entry)| key != name || value.is_some_and(|filter| filter != entry));
    }

    pub fn set(&mut self, name: String, value: String) {
        let mut replacement = Some(value);
        self.pairs.retain_mut(|(key, entry)| {
            if key != &name {
                true
            } else if let Some(value) = replacement.take() {
                *entry = value;
                true
            } else {
                false
            }
        });
        if let Some(value) = replacement {
            self.append(name, value);
        }
    }

    pub fn sort(&mut self) {
        // Stable Web IDL code unit order, including supplementary characters.
        self.pairs
            .sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
    }
}

struct Cursor {
    mode: Mode,
    index: usize,
}

pub enum Mode {
    Keys,
    Values,
    Entries,
}

pub enum Item<'a> {
    Single(&'a str),
    Pair(&'a str, &'a str),
    End,
}

pub fn cursor(mode: Mode) -> Object {
    Object::new("URLSearchParams Iterator", None, Cursor { mode, index: 0 })
}

pub fn next<'a>(source: &'a Object, iterator: &mut Object) -> Option<Item<'a>> {
    let params = source.data.downcast_ref::<Params>()?;
    let cursor = iterator.borrow::<Cursor>("URLSearchParams Iterator")?;
    let Some((key, value)) = params.pairs.get(cursor.index) else {
        return Some(Item::End);
    };
    cursor.index += 1;
    Some(match cursor.mode {
        Mode::Entries => Item::Pair(key, value),
        Mode::Keys => Item::Single(key),
        Mode::Values => Item::Single(value),
    })
}

/// The creating document owns the URL, not the Blob wrapper. Acquiring a
/// resource clones only the immutable backing reference. Revocation prevents
/// future acquisition, without invalidating existing readers.
#[derive(Default)]
pub struct ObjectUrls(HashMap<String, Blob>);

impl ObjectUrls {
    pub fn create(&mut self, document: Option<&str>, blob: &Blob) -> String {
        let origin = document
            .and_then(|s| Url::parse(s).ok())
            .map(|u| quirks::origin(&u))
            .unwrap_or_else(|| "null".to_owned());
        let key = format!("blob:{origin}/{}", uuid::Uuid::new_v4());
        self.0.insert(key.clone(), blob.clone());
        key
    }
    pub fn acquire(&self, url: &str) -> Option<Blob> {
        self.0.get(url.split('#').next()?).cloned()
    }
    pub fn revoke(&mut self, url: &str) {
        self.0.remove(url);
    }
}

#[test]
fn revoked_urls_do_not_invalidate_an_acquired_blob() {
    let mut source = crate::primitives::binary::BlobBuilder::new(false);
    source.push_bytes(&[1, 2]);
    let mut urls = ObjectUrls::default();
    let key = urls.create(
        Some("https://EXAMPLE.test:443/path"),
        &source.finish(&[], None),
    );
    assert!(key.starts_with("blob:https://example.test/"));
    let acquired = urls.acquire(&format!("{key}#ref")).unwrap();
    urls.revoke(&key);
    assert!(urls.acquire(&key).is_none());
    assert_eq!(acquired.bytes(), [1, 2]);
}
