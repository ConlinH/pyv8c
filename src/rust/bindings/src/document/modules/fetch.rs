//! Per-Realm module map and shared response validation for HTTP, blob and data.
use super::*;
use crate::resource_abi as abi;
use pyv8c_web::network::http::{is_javascript_mime, is_json_mime, parse_data_url};
use std::slice;
fn mime_matches(kind: ModuleType, content_type: &str) -> bool {
    match kind {
        ModuleType::JavaScript => is_javascript_mime(content_type),
        ModuleType::Json => is_json_mime(content_type),
    }
}

pub(super) fn fetched(kind: ModuleType, mime: &str, integrity: &str, bytes: &[u8]) -> ModuleStatus {
    if !mime_matches(kind, mime) {
        ModuleStatus::FetchFailed("Failed to load module script: invalid MIME type.".into())
    } else if !pyv8c_web::network::integrity::matches(integrity, bytes) {
        ModuleStatus::FetchFailed("Failed to load module script: integrity mismatch.".into())
    } else {
        ModuleStatus::Fetched {
            source: decode_source(bytes),
        }
    }
}

fn decode_source(bytes: &[u8]) -> String {
    let body = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    String::from_utf8_lossy(body).into_owned()
}

impl Session {
    fn module_fetch_origin(&self, realm: Realm) -> String {
        self.dom
            .loading
            .origin(realm)
            .or_else(|| self.messages.worker().map(|w| w.origin.as_str()))
            .unwrap_or("null")
            .to_owned()
    }

    pub(super) fn ensure_module(
        &mut self,
        realm: Realm,
        url: Url,
        kind: ModuleType,
        credentials: Credentials,
        integrity: String,
    ) -> u64 {
        let key = ModuleKey {
            url: url.as_str().to_owned(),
            kind,
        };
        if let Some(&existing) = self
            .modules
            .realms
            .get(&realm)
            .and_then(|s| s.map.get(&key))
        {
            return existing;
        }
        let mod_id = self.allocate_id();
        let url_str: String = url.clone().into();
        let status = match url.scheme() {
            "data" => match parse_data_url(url.as_str()) {
                Some((mime, bytes)) => fetched(kind, &mime, &integrity, &bytes),
                None => ModuleStatus::FetchFailed("Failed to decode module data URL.".into()),
            },
            "blob" => match self
                .timelines
                .get(&realm)
                .and_then(|t| t.object_urls.acquire(url.as_str()))
            {
                Some(blob) => fetched(kind, blob.mime(), &integrity, blob.bytes()),
                None => ModuleStatus::FetchFailed("Failed to fetch module script.".into()),
            },
            "http" | "https" => {
                let fetch_ticket = self.allocate_id();
                let origin = self.module_fetch_origin(realm);
                let command = Command {
                    ticket: fetch_ticket,
                    kind: abi::FETCH,
                    url: url_str.clone(),
                    method: "GET".into(),
                    origin,
                    credentials: match credentials {
                        Credentials::SameOrigin => "same-origin",
                        Credentials::Include => "include",
                        Credentials::Omit => "omit",
                    }
                    .into(),
                    mode: "cors".into(),
                    redirect: "follow".into(),
                    ..Default::default()
                };
                self.dom.loading.outgoing.push(command);
                self.modules.in_flight.insert(fetch_ticket, (realm, mod_id));
                ModuleStatus::Fetching {
                    ticket: fetch_ticket,
                    integrity,
                }
            }
            _ => ModuleStatus::FetchFailed("Unsupported module URL scheme.".into()),
        };
        let enqueue_compile = matches!(status, ModuleStatus::Fetched { .. });
        let state = self.modules.realms.entry(realm).or_default();
        state.map.insert(key, mod_id);
        state.records.insert(
            mod_id,
            ModuleRecord {
                kind,
                credentials,
                response_url: url_str,
                status,
            },
        );
        if enqueue_compile {
            state.compile_queue.push_back(mod_id);
        }
        mod_id
    }

    pub(crate) fn complete_module_fetch(
        &mut self,
        ticket: Ticket,
        response: &abi::Response,
    ) -> bool {
        let Some((realm, mod_id)) = self.modules.in_flight.remove(&ticket) else {
            return false;
        };
        let Some(state) = self.modules.realms.get_mut(&realm) else {
            return true;
        };
        let Some(record) = state.records.get_mut(&mod_id) else {
            return true;
        };
        if response.kind == abi::SUCCESS && (200..300).contains(&response.status) {
            let response_url = unsafe { response.url.text() }.map(str::to_owned);
            let response_type = unsafe { response.response_type.text() }.unwrap_or_default();
            let headers_ok = response.headers_len <= isize::MAX as usize / size_of::<abi::Header>()
                && (response.headers_len == 0 || !response.headers.is_null());
            let content_type = if headers_ok && response.headers_len != 0 {
                let headers =
                    unsafe { slice::from_raw_parts(response.headers, response.headers_len) };
                headers.iter().find_map(|h| {
                    let name = unsafe { h.name.text()? };
                    if name.eq_ignore_ascii_case("content-type") {
                        unsafe { h.value.read() }.and_then(|bytes| std::str::from_utf8(bytes).ok())
                    } else {
                        None
                    }
                })
            } else {
                None
            };
            let mut updated_url = None;
            if let Some(url) = response_url
                && !matches!(response_type, "opaque" | "opaqueredirect")
                && let ModuleStatus::Fetching { integrity, .. } = &record.status
            {
                record.response_url = url;
                if state.worker_entry == Some(mod_id) {
                    updated_url = Some(record.response_url.clone());
                }
                record.status = fetched(
                    record.kind,
                    content_type.unwrap_or_default(),
                    integrity,
                    response.body.as_ref(),
                );
                if matches!(record.status, ModuleStatus::Fetched { .. }) {
                    state.compile_queue.push_back(mod_id);
                }
            } else {
                record.status = ModuleStatus::FetchFailed("Invalid module response.".into());
            }
            if let Some(url) = updated_url {
                self.messages.set_worker_url(url);
            }
        } else {
            record.status = ModuleStatus::FetchFailed("Failed to fetch module script.".into());
        }
        self.advance_module_graphs(realm);
        true
    }
}
