//! Profile-local, memory-only subresource cookies. Never hold a lock across I/O.
use cookie::SameSite;
use cookie_store::{Cookie, CookieDomain, CookieExpiration};
use std::sync::Mutex;
use url::Url;

/// Detached snapshot of one stored cookie for host inspection.
#[derive(Debug, Clone, PartialEq)]
pub struct CookieSnapshot {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    pub secure: bool,
    pub http_only: bool,
    pub host_only: bool,
    pub same_site: String,
    pub expires: Option<f64>,
}

/// Persisted cookie record stored on disk for a Profile.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PersistedCookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub host_only: bool,
    pub path: String,
    pub secure: bool,
    pub http_only: bool,
    pub same_site: String,
    pub expires: Option<i64>,
}

fn is_secure_origin(url: &Url) -> bool {
    url.scheme() == "https"
        || url.host_str().is_some_and(|host| {
            host.eq_ignore_ascii_case("localhost")
                || host.to_ascii_lowercase().ends_with(".localhost")
                || host
                    .trim_matches(|c| c == '[' || c == ']')
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
        })
}

fn parse_http_url(input: &str) -> Result<Url, String> {
    let url = Url::parse(input).map_err(|e| format!("invalid URL: {e}"))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err("URL must use http or https scheme with a host".to_owned());
    }
    Ok(url)
}

fn path_in_scope(cookie_path: &str, scope_path: &str) -> bool {
    scope_path == "/"
        || cookie_path == scope_path
        || (cookie_path.starts_with(scope_path)
            && (scope_path.ends_with('/')
                || cookie_path.as_bytes().get(scope_path.len()) == Some(&b'/')))
}

fn snapshot_cookie(c: &Cookie<'static>) -> CookieSnapshot {
    let (domain, host_only) = match &c.domain {
        CookieDomain::HostOnly(d) => (d.clone(), true),
        CookieDomain::Suffix(d) => (d.clone(), false),
        CookieDomain::NotPresent | CookieDomain::Empty => (String::new(), true),
    };
    let same_site = match c.same_site() {
        Some(SameSite::Strict) => "strict",
        Some(SameSite::Lax) => "lax",
        Some(SameSite::None) => "none",
        None => "",
    }
    .to_owned();
    let expires = match c.expires {
        CookieExpiration::AtUtc(dt) => Some(dt.unix_timestamp() as f64),
        CookieExpiration::SessionEnd => None,
    };
    CookieSnapshot {
        name: c.name().to_owned(),
        value: c.value().to_owned(),
        domain,
        path: c.path.to_string(),
        secure: c.secure() == Some(true),
        http_only: c.http_only() == Some(true),
        host_only,
        same_site,
        expires,
    }
}

/// The transport alone may update cookies. Engine sessions borrow a read-only
/// view of this jar; neither the HTTP client nor transport callbacks escape.
#[derive(Default)]
pub struct CookieJar(Mutex<Vec<Cookie<'static>>>);

pub(super) fn same_site(a: &Url, b: &Url) -> bool {
    let site = |url: &Url| {
        let host = url.host_str().unwrap_or_default();
        psl::domain_str(host).unwrap_or(host).to_owned()
    };
    a.scheme() == b.scheme() && site(a) == site(b)
}

impl CookieJar {
    pub fn script_value(&self, url: &str) -> String {
        Url::parse(url)
            .ok()
            .filter(|url| matches!(url.scheme(), "http" | "https"))
            .and_then(|url| self.header(&url, true, true))
            .unwrap_or_default()
    }

    pub fn matching(
        &self,
        url: &str,
        include_http_only: bool,
    ) -> Result<Vec<CookieSnapshot>, String> {
        let parsed = parse_http_url(url)?;
        let jar = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let mut selected: Vec<_> = jar
            .iter()
            .filter(|c| {
                !c.is_expired()
                    && (include_http_only || c.http_only() != Some(true))
                    && c.matches(&parsed)
                    && (is_secure_origin(&parsed) || c.secure() != Some(true))
            })
            .collect();
        selected.sort_by_key(|c| std::cmp::Reverse(c.path.len()));
        let snapshots = selected.into_iter().map(snapshot_cookie).collect();
        drop(jar);
        Ok(snapshots)
    }

    pub fn header_for(&self, url: &str, include_http_only: bool) -> Result<String, String> {
        let parsed = parse_http_url(url)?;
        Ok(self
            .header(&parsed, true, !include_http_only)
            .unwrap_or_default())
    }

    pub fn export_persisted(&self, persist_session_cookies: bool) -> Vec<PersistedCookie> {
        let mut jar = self.0.lock().unwrap_or_else(|e| e.into_inner());
        jar.retain(|c| !c.is_expired());
        let out = jar
            .iter()
            .filter_map(|c| {
                let expires = match c.expires {
                    CookieExpiration::AtUtc(dt) => Some(dt.unix_timestamp()),
                    CookieExpiration::SessionEnd if persist_session_cookies => None,
                    CookieExpiration::SessionEnd => return None,
                };
                let (domain, host_only) = match &c.domain {
                    CookieDomain::HostOnly(d) => (d.clone(), true),
                    CookieDomain::Suffix(d) => (d.clone(), false),
                    CookieDomain::NotPresent | CookieDomain::Empty => return None,
                };
                let same_site = match c.same_site() {
                    Some(SameSite::Strict) => "strict",
                    Some(SameSite::Lax) => "lax",
                    Some(SameSite::None) => "none",
                    None => "",
                }
                .to_owned();
                Some(PersistedCookie {
                    name: c.name().to_owned(),
                    value: c.value().to_owned(),
                    domain,
                    host_only,
                    path: c.path.to_string(),
                    secure: c.secure() == Some(true),
                    http_only: c.http_only() == Some(true),
                    same_site,
                    expires,
                })
            })
            .collect();
        drop(jar);
        out
    }

    pub fn import_persisted(&self, cookies: Vec<PersistedCookie>, persist_session_cookies: bool) {
        let now = cookie::time::OffsetDateTime::now_utc();
        let has_ctl = |s: &str| s.bytes().any(|b| matches!(b, 0 | b'\r' | b'\n'));
        let mut jar = self.0.lock().unwrap_or_else(|e| e.into_inner());
        jar.retain(|c| !c.is_expired());
        for c in cookies {
            let expires_dt = match c.expires {
                None if persist_session_cookies => None,
                None => continue,
                Some(ts) => {
                    let Ok(dt) = cookie::time::OffsetDateTime::from_unix_timestamp(ts) else {
                        continue;
                    };
                    if dt <= now {
                        continue;
                    }
                    Some(dt)
                }
            };
            if c.domain.is_empty()
                || !c.path.starts_with('/')
                || has_ctl(&c.name)
                || has_ctl(&c.value)
                || has_ctl(&c.domain)
                || has_ctl(&c.path)
                || http::HeaderName::from_bytes(c.name.as_bytes()).is_err()
            {
                continue;
            }
            let host = if c.domain.contains(':') && !c.domain.starts_with('[') {
                format!("[{}]", c.domain)
            } else {
                c.domain.clone()
            };
            let scheme = if c.secure { "https" } else { "http" };
            let Ok(req_url) = Url::parse(&format!("{scheme}://{host}{}", c.path)) else {
                continue;
            };
            let mut builder = cookie::Cookie::build((c.name, c.value))
                .path(c.path)
                .secure(c.secure)
                .http_only(c.http_only);
            if !c.host_only {
                builder = builder.domain(c.domain);
            }
            match c.same_site.as_str() {
                "strict" => builder = builder.same_site(SameSite::Strict),
                "lax" => builder = builder.same_site(SameSite::Lax),
                "none" => builder = builder.same_site(SameSite::None),
                _ => {}
            }
            if let Some(dt) = expires_dt {
                builder = builder.expires(dt);
            }
            let raw = builder.build();
            let Ok(stored) = Cookie::try_from_raw_cookie(&raw, &req_url) else {
                continue;
            };
            if stored.is_expired() {
                continue;
            }
            let owned = stored.into_owned();
            if let Some(i) = jar.iter().position(|v| {
                v.name() == owned.name()
                    && v.domain.as_cow() == owned.domain.as_cow()
                    && *v.path == *owned.path
            }) {
                jar[i] = owned;
            } else {
                if jar.len() == 3000 {
                    jar.remove(0);
                }
                jar.push(owned);
            }
        }
    }

    pub fn clear(
        &self,
        url: Option<&str>,
        domain: Option<&str>,
        path: Option<&str>,
        name: Option<&str>,
    ) -> Result<usize, String> {
        if url.is_some() && (domain.is_some() || path.is_some()) {
            return Err("cannot combine url with domain or path".to_owned());
        }
        let parsed_url = url.map(parse_http_url).transpose()?;
        let normalized_domain = domain
            .map(|raw| {
                let d = raw.trim_start_matches('.').to_ascii_lowercase();
                if d.is_empty() {
                    return Err("domain must be non-empty".to_owned());
                }
                Ok(d)
            })
            .transpose()?;
        if let Some(p) = path
            && !p.starts_with('/')
        {
            return Err("path must start with '/'".to_owned());
        }
        if let Some(n) = name
            && n.is_empty()
        {
            return Err("name must be non-empty".to_owned());
        }
        let mut jar = self.0.lock().unwrap_or_else(|e| e.into_inner());
        jar.retain(|c| !c.is_expired());
        if parsed_url.is_none() && normalized_domain.is_none() && path.is_none() && name.is_none() {
            let removed = jar.len();
            jar.clear();
            return Ok(removed);
        }
        let before = jar.len();
        let suffix = normalized_domain.as_ref().map(|d| format!(".{d}"));
        jar.retain(|c| {
            let mut matched = true;
            if let Some(ref u) = parsed_url {
                matched &= c.matches(u) && (is_secure_origin(u) || c.secure() != Some(true));
            }
            if let Some(ref target) = normalized_domain {
                let cookie_domain = c
                    .domain
                    .as_cow()
                    .map(|d| d.to_ascii_lowercase())
                    .unwrap_or_default();
                let dot = suffix.as_deref().unwrap();
                matched &= cookie_domain == *target || cookie_domain.ends_with(dot);
            }
            if let Some(target_path) = path {
                matched &= path_in_scope(c.path.as_ref(), target_path);
            }
            if let Some(target_name) = name {
                matched &= c.name() == target_name;
            }
            !matched
        });
        Ok(before - jar.len())
    }

    pub(super) fn header(&self, url: &Url, local: bool, script_access: bool) -> Option<String> {
        let jar = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let mut selected: Vec<_> = jar
            .iter()
            .filter(|c| {
                !c.is_expired()
                    && (!script_access || c.http_only() != Some(true))
                    && c.matches(url)
                    && (is_secure_origin(url) || c.secure() != Some(true))
                    && (local || c.same_site() == Some(SameSite::None))
            })
            .collect();
        selected.sort_by_key(|c| std::cmp::Reverse(c.path.len()));
        let count = selected.len();
        if selected.is_empty() {
            drop(jar);
            tracing::trace!(target: "pyv8c.cookie", count, script_access, local, "cookie.selected");
            return None;
        }
        let mut header = String::new();
        for c in selected {
            if !header.is_empty() {
                header.push_str("; ");
            }
            header.push_str(c.name());
            header.push('=');
            header.push_str(c.value());
        }
        drop(jar);
        tracing::trace!(target: "pyv8c.cookie", count, script_access, local, "cookie.selected");
        Some(header)
    }
    pub fn store_script(&self, url: &str, line: &str) {
        let Some(parsed) = Url::parse(url)
            .ok()
            .filter(|url| matches!(url.scheme(), "http" | "https"))
        else {
            return;
        };
        self.store_inner(&parsed, true, true, line);
    }

    pub(super) fn store(&self, url: &Url, local: bool, line: &str) {
        self.store_inner(url, local, false, line);
    }

    fn store_inner(&self, url: &Url, local: bool, script_access: bool, line: &str) {
        let source = if script_access { "script" } else { "http" };
        let reject = |reason: &'static str| {
            tracing::trace!(target: "pyv8c.cookie", reason, source, "cookie.rejected");
        };
        if line.len() > 4096 {
            reject("size_limit");
            return;
        }
        if line.bytes().any(|b| matches!(b, 0 | b'\r' | b'\n')) {
            reject("control_char");
            return;
        }
        if line
            .split(';')
            .skip(1)
            .any(|v| v.trim().eq_ignore_ascii_case("partitioned"))
        {
            reject("partitioned_not_supported");
            return;
        }
        let Ok(c) = Cookie::parse(line, url) else {
            reject("invalid_cookie");
            return;
        };
        if script_access && c.http_only() == Some(true) {
            reject("http_only_from_script");
            return;
        }
        let secure = c.secure() == Some(true);
        let none = c.same_site() == Some(SameSite::None);
        let name = c.name().to_ascii_lowercase();
        if http::HeaderName::from_bytes(c.name().as_bytes()).is_err()
            || (secure && !is_secure_origin(url))
            || (!local && !none)
            || (!secure && (none || name.starts_with("__secure-") || name.starts_with("__host-")))
            || (name.starts_with("__host-") && (c.domain().is_some() || c.path() != Some("/")))
            || matches!(&c.domain,CookieDomain::Suffix(d) if psl::domain_str(d).is_none() || d.parse::<std::net::IpAddr>().is_ok())
        {
            reject("cookie_policy");
            return;
        }
        // Metadata only; snapshot before moving the cookie, publish after unlocking.
        let metadata =
            tracing::enabled!(target: "pyv8c.cookie", tracing::Level::DEBUG).then(|| {
                (
                    c.name().to_owned(),
                    c.value().to_owned(),
                    c.domain.as_cow().map(|value| value.into_owned()),
                    c.path.to_string(),
                    c.http_only() == Some(true),
                    format!("{:?}", c.same_site()),
                )
            });
        let mut jar = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let before = jar.len();
        jar.retain(|v| !v.is_expired());
        let expired = before - jar.len();
        let mut evicted = false;
        let action = if !is_secure_origin(url)
            && jar
                .iter()
                .any(|v| v.secure() == Some(true) && v.name() == c.name() && v.domain.matches(url))
        {
            "rejected_secure_overwrite"
        } else if let Some(i) = jar.iter().position(|v| {
            v.name() == c.name() && v.domain.as_cow() == c.domain.as_cow() && *v.path == *c.path
        }) {
            if script_access && jar[i].http_only() == Some(true) {
                "rejected_http_only_overwrite"
            } else if c.is_expired() {
                jar.remove(i);
                "delete"
            } else {
                jar[i] = c.into_owned();
                "replace"
            }
        } else if !c.is_expired() {
            if jar.len() == 3000 {
                jar.remove(0);
                evicted = true;
            }
            jar.push(c.into_owned());
            "insert"
        } else {
            "expired_noop"
        };
        drop(jar);
        if let Some((name, value, domain, path, http_only, same_site)) = metadata {
            tracing::debug!(target: "pyv8c.cookie", source, action, name, value, domain, path, secure, http_only, same_site, expired, evicted, "cookie.store.result");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching_header_and_visibility_boundaries() {
        let jar = CookieJar::default();
        let http_root = Url::parse("http://example.com/").unwrap();
        let http_app = Url::parse("http://example.com/app/page").unwrap();
        let https_app = Url::parse("https://example.com/app/page").unwrap();
        let sub_url = Url::parse("https://sub.example.com/app/page").unwrap();

        jar.store(&http_root, true, "root=1; Path=/");
        jar.store(&http_app, true, "app=2; Path=/app");
        jar.store(&http_app, true, "sec=3; Path=/app; HttpOnly");
        jar.store(&https_app, true, "tls=4; Path=/app; Secure; SameSite=None");
        jar.store(
            &https_app,
            true,
            "shared=5; Domain=example.com; Path=/; Max-Age=3600; SameSite=Lax",
        );

        let all_http = jar.matching("http://example.com/app/x", true).unwrap();
        let names_all_http: Vec<_> = all_http.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names_all_http, vec!["app", "sec", "root", "shared"]);
        assert!(all_http.iter().find(|c| c.name == "sec").unwrap().http_only);
        assert!(all_http.iter().find(|c| c.name == "app").unwrap().host_only);
        assert!(
            !all_http
                .iter()
                .find(|c| c.name == "shared")
                .unwrap()
                .host_only
        );
        assert_eq!(
            all_http
                .iter()
                .find(|c| c.name == "shared")
                .unwrap()
                .same_site,
            "lax"
        );
        assert!(
            all_http
                .iter()
                .find(|c| c.name == "shared")
                .unwrap()
                .expires
                .is_some()
        );
        assert!(
            all_http
                .iter()
                .find(|c| c.name == "app")
                .unwrap()
                .expires
                .is_none()
        );

        let script_http = jar.matching("http://example.com/app/x", false).unwrap();
        let names_script_http: Vec<_> = script_http.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names_script_http, vec!["app", "root", "shared"]);
        assert_eq!(
            jar.header_for("http://example.com/app/x", true).unwrap(),
            "app=2; sec=3; root=1; shared=5"
        );
        assert_eq!(
            jar.header_for("http://example.com/app/x", false).unwrap(),
            "app=2; root=1; shared=5"
        );

        let https_names: Vec<_> = jar
            .matching(https_app.as_str(), true)
            .unwrap()
            .into_iter()
            .map(|c| c.name)
            .collect();
        assert_eq!(https_names, vec!["app", "sec", "tls", "root", "shared"]);
        let sub_names: Vec<_> = jar
            .matching(sub_url.as_str(), true)
            .unwrap()
            .into_iter()
            .map(|c| c.name)
            .collect();
        assert_eq!(sub_names, vec!["shared"]);

        assert!(jar.matching("file:///tmp/a", true).is_err());
        assert!(jar.header_for("about:blank", true).is_err());
    }

    #[test]
    fn clear_scopes_validation_and_expired_purge() {
        let jar = CookieJar::default();
        let a = Url::parse("https://example.com/app/sub").unwrap();
        let b = Url::parse("https://example.com/apple").unwrap();
        let s = Url::parse("https://api.example.com/app").unwrap();
        let other = Url::parse("https://other.test/").unwrap();

        jar.store(&a, true, "c_app=1; Path=/app");
        jar.store(&a, true, "c_sub=2; Path=/app/sub");
        jar.store(&b, true, "c_apple=3; Path=/apple");
        jar.store(&s, true, "c_api=4; Path=/app");
        jar.store(&other, true, "c_other=5; Path=/");
        // Insert a cookie that expires immediately via Expires in the past.
        jar.store(
            &a,
            true,
            "c_exp=0; Path=/; Expires=Thu, 01 Jan 1970 00:00:00 GMT",
        );

        // Validation errors.
        assert!(
            jar.clear(
                Some("https://example.com/"),
                Some("example.com"),
                None,
                None
            )
            .is_err()
        );
        assert!(
            jar.clear(Some("https://example.com/"), None, Some("/"), None)
                .is_err()
        );
        assert!(jar.clear(Some("not a url"), None, None, None).is_err());
        assert!(jar.clear(None, Some(""), None, None).is_err());
        assert!(jar.clear(None, Some("."), None, None).is_err());
        assert!(jar.clear(None, None, Some("app"), None).is_err());
        assert!(jar.clear(None, None, None, Some("")).is_err());

        // Path scope /app clears /app and /app/sub, not /apple.
        assert_eq!(
            jar.clear(None, Some(".Example.COM"), Some("/app"), None)
                .unwrap(),
            3
        );
        assert_eq!(
            jar.header_for("https://example.com/apple", true).unwrap(),
            "c_apple=3"
        );
        assert_eq!(
            jar.header_for("https://other.test/", true).unwrap(),
            "c_other=5"
        );

        // URL + name filter.
        assert_eq!(
            jar.clear(Some("https://example.com/apple"), None, None, Some("nope"))
                .unwrap(),
            0
        );
        assert_eq!(
            jar.clear(
                Some("https://example.com/apple"),
                None,
                None,
                Some("c_apple")
            )
            .unwrap(),
            1
        );

        // Clear all remaining.
        assert_eq!(jar.clear(None, None, None, None).unwrap(), 1);
        assert_eq!(jar.clear(None, None, None, None).unwrap(), 0);
    }

    #[test]
    fn clear_url_respects_secure_attribute() {
        let jar = CookieJar::default();
        let https = Url::parse("https://example.com/").unwrap();
        jar.store(&https, true, "sec=1; Path=/; Secure");
        jar.store(&https, true, "plain=2; Path=/");

        assert_eq!(
            jar.clear(Some("http://example.com/"), None, None, None)
                .unwrap(),
            1
        );
        assert_eq!(
            jar.header_for("https://example.com/", true).unwrap(),
            "sec=1"
        );
    }

    #[test]
    fn store_script_policy_http_only_control_chars_and_loopback_secure() {
        let jar = CookieJar::default();
        let http_example = "http://example.com/app/page";
        let https_example = "https://example.com/app/page";
        let loopback = "http://127.0.0.1:8080/page";

        // Default path & explicit path set, replace, delete.
        jar.store_script(http_example, "a=1");
        jar.store_script(http_example, "b=2; Path=/");
        assert_eq!(jar.script_value(http_example), "a=1; b=2");
        assert_eq!(jar.script_value("http://example.com/"), "b=2");
        jar.store_script(http_example, "a=3");
        assert_eq!(jar.script_value(http_example), "a=3; b=2");
        jar.store_script(http_example, "a=; Max-Age=0");
        assert_eq!(jar.script_value(http_example), "b=2");

        // HttpOnly cannot be created, overwritten, or deleted by script.
        jar.store(
            &Url::parse(http_example).unwrap(),
            true,
            "sid=orig; Path=/; HttpOnly",
        );
        jar.store_script(http_example, "js_http=bad; Path=/; HttpOnly");
        jar.store_script(http_example, "sid=hacked; Path=/");
        jar.store_script(http_example, "sid=; Max-Age=0; Path=/");
        assert_eq!(
            jar.header_for("http://example.com/", true).unwrap(),
            "b=2; sid=orig"
        );
        assert_eq!(jar.script_value("http://example.com/"), "b=2");

        // Control chars rejected.
        jar.store_script(http_example, "bad1=x\r\nInjected=1");
        jar.store_script(http_example, "bad2=x\0y");
        jar.store_script(http_example, "bad3=x\ny");
        assert_eq!(jar.script_value("http://example.com/"), "b=2");

        // Secure rejected on plain non-loopback HTTP, accepted on HTTPS and loopback HTTP.
        jar.store_script(http_example, "sec_plain=1; Path=/; Secure");
        jar.store_script(https_example, "sec_tls=1; Path=/; Secure");
        jar.store_script(loopback, "sec_loop=1; Path=/; Secure");
        assert_eq!(
            jar.header_for("http://example.com/", true).unwrap(),
            "b=2; sid=orig"
        );
        assert_eq!(
            jar.header_for("https://example.com/", true).unwrap(),
            "b=2; sid=orig; sec_tls=1"
        );
        assert_eq!(jar.script_value(loopback), "sec_loop=1");
        assert_eq!(jar.header_for(loopback, true).unwrap(), "sec_loop=1");

        // Non-http(s) URL ignored.
        jar.store_script("about:blank", "x=1");
        jar.store_script("file:///tmp/x", "x=1");
    }
}
