//! Policy specific to an initiator-bound subresource. Navigation, host
//! requests and Fetch still share transport, cookies and the redirect loop.
use crate::{Request, Response, cookies::same_site, request::Hooks};
use anyhow::{Result, bail, ensure};
use http::{HeaderMap, StatusCode};
use std::collections::BTreeSet;
use url::Url;
use wreq::Client;

pub struct FetchResponse {
    pub response: Response,
    pub kind: &'static str,
    pub status_text: String,
    pub redirected: bool,
}

#[derive(PartialEq)]
enum Mode {
    SameOrigin,
    Cors,
    NoCors,
}
#[derive(PartialEq)]
enum Credentials {
    Include,
    SameOrigin,
    Omit,
}
#[derive(PartialEq)]
enum Redirect {
    Follow,
    Error,
    Manual,
}

pub struct FetchOptions {
    document: Option<Url>,
    mode: Mode,
    credentials: Credentials,
    redirect: Redirect,
    crossed: bool,
    tainted: bool,
    filter_opaque: bool,
}

impl FetchOptions {
    pub fn new(document: &str, mode: &str, credentials: &str, redirect: &str) -> Result<Self> {
        let document = match document {
            "null" => None,
            url => {
                let mut url = Url::parse(url)?;
                url.set_fragment(None);
                ensure!(
                    url.username().is_empty() && url.password().is_none(),
                    "invalid initiator"
                );
                matches!(url.scheme(), "http" | "https").then_some(url)
            }
        };
        let mode = match mode {
            "cors" => Mode::Cors,
            "same-origin" => Mode::SameOrigin,
            "no-cors" => Mode::NoCors,
            _ => bail!("invalid fetch mode"),
        };
        let credentials = match credentials {
            "include" => Credentials::Include,
            "same-origin" => Credentials::SameOrigin,
            "omit" => Credentials::Omit,
            _ => bail!("invalid credentials mode"),
        };
        let redirect = match redirect {
            "follow" => Redirect::Follow,
            "error" => Redirect::Error,
            "manual" => Redirect::Manual,
            _ => bail!("invalid redirect mode"),
        };
        ensure!(
            mode != Mode::NoCors || redirect == Redirect::Follow,
            "invalid no-cors redirect mode"
        );
        Ok(Self {
            document,
            mode,
            credentials,
            redirect,
            crossed: false,
            tainted: false,
            filter_opaque: true,
        })
    }

    pub(crate) fn stylesheet(document: &str, cors: Option<&str>) -> Result<Self> {
        if let Some(credentials) = cors {
            Self::new(document, "cors", credentials, "follow")
        } else {
            let mut options = Self::new(document, "no-cors", "same-origin", "follow")?;
            // CSS is opaque to script but the style engine must consume its bytes.
            options.filter_opaque = false;
            Ok(options)
        }
    }

    fn origin(&self) -> String {
        if !self.tainted
            && let Some(document) = &self.document
        {
            document.origin().ascii_serialization()
        } else {
            "null".to_owned()
        }
    }
    pub(crate) fn same_site(&self, url: &Url) -> bool {
        self.document
            .as_ref()
            .is_some_and(|doc| same_site(doc, url))
    }
    pub(crate) fn credentials(&self) -> bool {
        self.credentials == Credentials::Include
            || (self.credentials == Credentials::SameOrigin && !self.crossed)
    }
    fn cors(&self) -> bool {
        self.crossed && self.mode == Mode::Cors
    }
    pub(crate) fn opaque(&self) -> bool {
        self.crossed && self.mode == Mode::NoCors
    }
    pub(crate) fn filter_response(&self) -> bool {
        self.filter_opaque && self.opaque()
    }
    pub(crate) fn redirect(&mut self, current: &Url, next: &Url) -> Result<bool> {
        match self.redirect {
            Redirect::Error => bail!("redirect not allowed"),
            Redirect::Manual => Ok(false),
            Redirect::Follow => {
                if current.origin() != next.origin() && self.crossed {
                    self.tainted = true;
                }
                Ok(true)
            }
        }
    }

    pub(crate) fn check(&self, headers: &HeaderMap) -> Result<()> {
        if self.cors() {
            let single = |key| {
                let mut values = headers.get_all(key).iter();
                let value = values.next()?.to_str().ok()?;
                values.next().is_none().then_some(value)
            };
            let allow = single("access-control-allow-origin");
            ensure!(
                allow == Some(self.origin().as_str())
                    || (!self.credentials() && allow == Some("*")),
                "origin was not allowed"
            );
            ensure!(
                !self.credentials() || single("access-control-allow-credentials") == Some("true"),
                "credentials were not allowed"
            );
        }
        Ok(())
    }

    pub(crate) async fn prepare(
        &mut self,
        client: &Client,
        url: &Url,
        request: &Request,
        headers: &mut Vec<(String, String)>,
        hooks: Option<&Hooks>,
    ) -> Result<()> {
        self.crossed |= self
            .document
            .as_ref()
            .is_none_or(|doc| doc.origin() != url.origin());
        ensure!(
            !self.crossed || self.mode != Mode::SameOrigin,
            "cross-origin request denied"
        );
        if self.cors() || self.mode == Mode::NoCors {
            let unsafe_names: BTreeSet<&str> = request
                .headers
                .iter()
                .filter(|(k, v)| !safelisted(k, v))
                .map(|(k, _)| k.as_str())
                .collect();
            let simple = matches!(request.method.as_str(), "GET" | "HEAD" | "POST");
            if !simple || !unsafe_names.is_empty() {
                ensure!(self.cors(), "unsafe no-cors request");
                // No credentials or script-supplied values on OPTIONS. Failure
                // at any hop prevents submission of the corresponding method.
                let mut preflight = vec![
                    ("origin".into(), self.origin()),
                    (
                        "access-control-request-method".into(),
                        request.method.clone(),
                    ),
                    ("accept".into(), "*/*".into()),
                ];
                preflight.extend(headers.iter().filter(|(k, _)| k == "user-agent").cloned());
                if !unsafe_names.is_empty() {
                    preflight.push((
                        "access-control-request-headers".into(),
                        unsafe_names.iter().copied().collect::<Vec<_>>().join(","),
                    ));
                }
                let options = Request {
                    method: "OPTIONS".into(),
                    ..Request::default()
                };
                tracing::debug!(target: "pyv8c.network", method=%request.method, url=%crate::diagnostic_url(url.as_str()), "network.preflight.started");
                let response = options.send(client, url.as_str(), preflight, hooks).await?;
                tracing::trace!(target: "pyv8c.network", status=response.status().as_u16(), "network.preflight.headers");
                ensure!(response.status().is_success(), "preflight failed");
                let fields = response.headers();
                self.check(fields)?;
                let methods = tokens(fields, "access-control-allow-methods");
                ensure!(
                    simple
                        || methods.contains(request.method.as_str())
                        || (!self.credentials() && methods.contains("*")),
                    "method was not allowed"
                );
                let allowed = tokens(fields, "access-control-allow-headers");
                let wildcard = !self.credentials() && allowed.contains("*");
                for name in unsafe_names {
                    ensure!(
                        (wildcard && name != "authorization")
                            || allowed.iter().any(|k| k.eq_ignore_ascii_case(name)),
                        "request header was not allowed"
                    );
                }
            }
        }
        tracing::trace!(target: "pyv8c.network", cross_origin=self.crossed, credentials=self.credentials(), opaque=self.opaque(), "network.policy.prepared");
        if self.cors() || !matches!(request.method.as_str(), "GET" | "HEAD") {
            headers.push(("origin".into(), self.origin()));
        }
        if let Some(doc) = &self.document
            && !(doc.scheme() == "https" && url.scheme() != "https")
        {
            let referer = if self.crossed {
                format!("{}/", doc.origin().ascii_serialization())
            } else {
                doc.to_string()
            };
            headers.push(("referer".into(), referer));
        }
        if !headers.iter().any(|(key, _)| key == "accept") {
            headers.push(("accept".into(), "*/*".into()));
        }
        Ok(())
    }

    pub(crate) fn filter(&self, headers: &HeaderMap) -> Vec<(String, Vec<u8>)> {
        let exposed = tokens(headers, "access-control-expose-headers");
        let all = !self.cors() || (!self.credentials() && exposed.contains("*"));
        headers
            .iter()
            .filter(|(name, _)| {
                let key = name.as_str();
                !matches!(key, "set-cookie" | "set-cookie2")
                    && (all
                        || matches!(
                            key,
                            "cache-control"
                                | "content-language"
                                | "content-length"
                                | "content-type"
                                | "expires"
                                | "last-modified"
                                | "pragma"
                        )
                        || exposed.iter().any(|k| k.eq_ignore_ascii_case(key)))
            })
            .map(|(k, v)| (k.to_string(), v.as_bytes().to_vec()))
            .collect()
    }
}

impl FetchResponse {
    pub(crate) fn filtered(url: Option<Url>) -> Self {
        Self {
            kind: if url.is_some() {
                "opaqueredirect"
            } else {
                "opaque"
            },
            response: Response {
                url: url.map(String::from).unwrap_or_default(),
                ..Default::default()
            },
            redirected: false,
            status_text: String::new(),
        }
    }
    pub(crate) fn received(
        response: Response,
        options: Option<&FetchOptions>,
        redirected: bool,
        http1: bool,
    ) -> Self {
        let status_text = if options.is_some() && http1 {
            StatusCode::from_u16(response.status)
                .ok()
                .and_then(|code| code.canonical_reason())
                .unwrap_or_default()
                .into()
        } else {
            String::new()
        };
        Self {
            response,
            redirected,
            status_text,
            kind: if options.is_some_and(FetchOptions::opaque) {
                "opaque"
            } else if options.is_some_and(FetchOptions::cors) {
                "cors"
            } else {
                "basic"
            },
        }
    }
}

fn tokens<'a>(headers: &'a HeaderMap, key: &str) -> BTreeSet<&'a str> {
    headers
        .get_all(key)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|s| s.split(','))
        .map(str::trim_ascii)
        .collect()
}

fn safelisted(name: &str, value: &str) -> bool {
    if name != "range" {
        return pyv8c_web::network::http::headers::no_cors(name, value);
    }
    if value.len() > 128 {
        return false;
    }
    let Some((start, end)) = value.strip_prefix("bytes=").and_then(|v| v.split_once('-')) else {
        return false;
    };
    let Ok(start) = start.parse::<u64>() else {
        return false;
    };
    end.is_empty() || end.parse::<u64>().is_ok_and(|last| last >= start)
}
