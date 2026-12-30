use super::*;
use crate::api::dom::Invocation;
use crate::bridge::arguments::{Arg, Return};
use crate::diagnostics::{Reporter, runtime_log};
use crate::runtime::objects::Cleanup;
use pyv8c_web::{Action, network::http::resolve};

pub(crate) fn dom_signature(
    owner: &str,
    key: &str,
    action: pyv8c_web::Action,
) -> Option<&'static [pyv8c_web::protocol::service::Param]> {
    use pyv8c_web::Action;
    match (owner, key, action) {
        ("WorkerGlobalScope", "location" | "navigator" | "performance" | "origin", Action::Get) => {
            Some(&[])
        }
        ("DedicatedWorkerGlobalScope", "name", Action::Get) => Some(&[]),
        _ => None,
    }
}

pub(crate) fn create(s: &mut Session, realm: u32, arguments: &[Arg<'_>]) -> Option<Return> {
    use crate::document::modules::Credentials;
    let (raw, name, kind, credentials, credentials_enum) = match arguments {
        [Arg::Text(url)] => (
            String::from_utf16_lossy(url),
            String::new(),
            "classic",
            "same-origin",
            Credentials::SameOrigin,
        ),
        [
            Arg::Text(url),
            Arg::Enum(credentials),
            Arg::Text(name),
            Arg::Enum(worker_type),
        ] => {
            let (credentials, credentials_enum) = match credentials {
                0 => ("omit", Credentials::Omit),
                1 => ("same-origin", Credentials::SameOrigin),
                2 => ("include", Credentials::Include),
                _ => return Some(Return::TypeError("Invalid worker credentials mode")),
            };
            let kind = match worker_type {
                0 => "classic",
                1 => "module",
                _ => return Some(Return::TypeError("Invalid worker type")),
            };
            (
                String::from_utf16_lossy(url),
                String::from_utf16_lossy(name),
                kind,
                credentials,
                credentials_enum,
            )
        }
        _ => return Some(Return::TypeError("Invalid worker URL")),
    };
    let is_module = kind == "module";
    let base = s
        .timelines
        .get(&realm)
        .and_then(|t| t.window)
        .and_then(|(_, doc)| s.dom.base_uri(doc))
        .or_else(|| s.messages.worker().map(|w| w.url.clone()))?;
    let url = match resolve(&raw, Some(&base)) {
        Ok(url) => url,
        Err(_) => return Some(Return::TypeError("Invalid worker URL")),
    };
    if !matches!(url.scheme(), "http" | "https" | "blob" | "data") {
        return Some(Return::TypeError("Unsupported worker URL scheme"));
    }
    let origin = s
        .dom
        .loading
        .serialized_origin(realm)
        .or_else(|| s.messages.worker().map(|w| w.origin.as_str()))
        .unwrap_or("null")
        .to_owned();
    let referrer = s.dom.loading.referrer(realm).unwrap_or(&base).to_owned();
    if matches!(url.scheme(), "http" | "https") && url.origin().ascii_serialization() != origin {
        return Some(Return::Exception(
            "SecurityError",
            "Failed to construct 'Worker': Script cannot be accessed from this origin.",
        ));
    }
    let worker_origin = if url.scheme() == "data" {
        "null".to_owned()
    } else {
        origin
    };
    let mut body = Vec::new();
    let (inline, entry) = if is_module {
        match url.scheme() {
            "blob" => match s
                .timelines
                .get_mut(&realm)?
                .object_urls
                .acquire(url.as_str())
            {
                Some(blob) => (
                    false,
                    WorkerEntry::ModuleInline {
                        bytes: blob.bytes().to_vec(),
                        mime: blob.mime().to_owned(),
                    },
                ),
                None => (false, WorkerEntry::ModuleInvalid),
            },
            "data" => match pyv8c_web::network::http::parse_data_url(url.as_str()) {
                Some((mime, bytes)) => (false, WorkerEntry::ModuleInline { bytes, mime }),
                None => (false, WorkerEntry::ModuleInvalid),
            },
            _ => (false, WorkerEntry::ModuleFetch),
        }
    } else {
        let inline = match url.scheme() {
            "blob" => {
                let blob = s
                    .timelines
                    .get_mut(&realm)?
                    .object_urls
                    .acquire(url.as_str())?;
                body.extend_from_slice(blob.bytes());
                true
            }
            "data" => {
                body = pyv8c_web::network::http::decode_data_url(url.as_str())?;
                true
            }
            _ => false,
        };
        (inline, WorkerEntry::Classic)
    };
    let object = publish(s, pyv8c_web::runtime::events::target_for("Worker"))?;
    runtime_log!(Reporter::for_session(s), 1, "worker.create.requested", {"realm":realm,"handle":object.handle,"url":pyv8c_web::network::http::diagnostic_url(url.as_str()),"inline":inline,"kind":kind});
    let endpoint = broker().pair(Some(WorkerInfo {
        url: url.to_string(),
        name: name.clone(),
        origin: worker_origin,
        is_module,
        credentials: credentials_enum,
        entry,
    }));
    s.objects.track(object.handle, Cleanup::Message);
    s.messages.bind_worker(realm, object.handle, endpoint ^ 1);
    let ticket = s.allocate_id();
    s.messages.worker_ticket(ticket, object.handle);
    let flags = (if inline {
        crate::resource_abi::INLINE
    } else {
        0
    }) | (if is_module {
        crate::resource_abi::WORKER_MODULE
    } else {
        0
    });
    s.messages.outgoing.push(crate::bridge::resources::Command {
        ticket,
        kind: crate::resource_abi::WORKER,
        flags,
        url: url.into(),
        worker_id: endpoint,
        referrer,
        credentials: credentials.to_owned(),
        body: Some(pyv8c_web::primitives::binary::Blob::from_bytes(body, "")),
        ..Default::default()
    });
    Some(Return::Bound(object.handle))
}

pub(crate) fn import_scripts(s: &mut Session, realm: u32, arguments: &[Arg<'_>]) -> Option<Return> {
    if s.messages.worker().is_some_and(|w| w.is_module) {
        return Some(Return::TypeError(
            "Module scripts don't support importScripts().",
        ));
    }
    let [Arg::Group(n), rest @ ..] = arguments else {
        return Some(Return::TypeError("Invalid importScripts arguments"));
    };
    if *n != rest.len() {
        return Some(Return::TypeError("Invalid importScripts arguments"));
    }
    if rest.is_empty() {
        return Some(Return::Undefined);
    }
    let base = s.messages.worker()?.url.clone();
    let mut urls = std::collections::VecDeque::with_capacity(rest.len());
    for arg in rest {
        let Arg::Text(raw) = arg else {
            return Some(Return::TypeError("Expected a script URL string"));
        };
        let raw = String::from_utf16_lossy(raw);
        let Ok(url) = resolve(&raw, Some(&base)) else {
            return Some(Return::Exception(
                "SyntaxError",
                "Failed to execute 'importScripts': invalid URL.",
            ));
        };
        urls.push_back(url.into());
    }
    let id = s.insert_owned(Cleanup::Message, Object::host_object("ImportScriptsCursor"));
    s.messages.import_cursors.insert(
        id,
        ImportCursor {
            realm,
            referrer: base,
            urls,
        },
    );
    Some(Return::RunScripts(id))
}

fn next_script(s: &mut Session, cursor: u64) -> Option<Return> {
    let (realm, referrer, url) = {
        let entry = s.messages.import_cursors.get_mut(&cursor)?;
        let Some(url) = entry.urls.pop_front() else {
            return Some(Return::Undefined);
        };
        (entry.realm, entry.referrer.clone(), url)
    };
    let bytes = if url.starts_with("blob:") {
        let Some(blob) = s.timelines.get_mut(&realm)?.object_urls.acquire(&url) else {
            return Some(Return::Exception(
                "NetworkError",
                "Failed to load imported script.",
            ));
        };
        blob.bytes().to_vec()
    } else if url.starts_with("data:") {
        let Some(decoded) = pyv8c_web::network::http::decode_data_url(&url) else {
            return Some(Return::Exception(
                "NetworkError",
                "Failed to load imported script.",
            ));
        };
        decoded
    } else if url.starts_with("http://") || url.starts_with("https://") {
        let Some((status, content_type, body)) = s.storage.profile.fetch_sync(&url, &referrer)
        else {
            return Some(Return::Exception(
                "NetworkError",
                "Failed to load imported script.",
            ));
        };
        if !(200..300).contains(&status) {
            return Some(Return::Exception(
                "NetworkError",
                "Failed to load imported script.",
            ));
        }
        if !content_type.is_empty() && !pyv8c_web::network::http::is_javascript_mime(&content_type)
        {
            return Some(Return::Exception(
                "NetworkError",
                "Imported script has an unsupported MIME type.",
            ));
        }
        body
    } else {
        return Some(Return::Exception(
            "NetworkError",
            "Unsupported script URL scheme.",
        ));
    };
    let body = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
    let source = String::from_utf8_lossy(body).into_owned();
    Some(Return::Strings(vec![url, source]))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_next_script(
    session: *mut Session,
    cursor: u64,
    out: *mut crate::bridge::result::DataReply,
) -> bool {
    crate::reply(out, || {
        let s = unsafe { session.as_mut() }?;
        next_script(s, cursor)?.lower(s, 0)
    })
}

pub(crate) fn operation(
    s: &mut Session,
    owner: &str,
    key: &str,
    action: Action,
    receiver: u64,
    realm: u32,
    arguments: &[Arg<'_>],
) -> Option<Return> {
    match (owner, key, action) {
        ("BroadcastChannel", "constructor", Action::Construct) => {
            let [Arg::Text(raw)] = arguments else {
                return Some(Return::TypeError("Expected a channel name"));
            };
            if !s.timelines.contains_key(&realm) {
                return Some(Return::TypeError("Invalid channel realm"));
            }
            let name = String::from_utf16_lossy(raw);
            let origin = s
                .dom
                .loading
                .serialized_origin(realm)
                .or_else(|| s.messages.worker().map(|w| w.origin.as_str()))
                .unwrap_or("null");
            let scope = if origin == "null" {
                BroadcastScope::Opaque(
                    s.diagnostic_id,
                    s.dom.document_token(realm).unwrap_or(realm),
                )
            } else {
                BroadcastScope::Origin(origin.to_owned())
            };
            let id = s.insert_owned(
                Cleanup::Message,
                pyv8c_web::runtime::events::target_for("BroadcastChannel"),
            );
            let endpoint = broker().pair(None);
            s.storage
                .profile
                .broadcast
                .register(scope.clone(), name.clone(), endpoint);
            s.messages
                .broadcast_channels
                .insert(id, BroadcastMeta { name, scope });
            s.messages.bind(realm, id, endpoint, Kind::Broadcast);
            s.messages.start(id);
            Some(Return::Bound(id))
        }
        ("BroadcastChannel", "name", Action::Get) => {
            let meta = s.messages.broadcast_channels.get(&receiver)?;
            Some(Return::Text(meta.name.encode_utf16().collect()))
        }
        ("BroadcastChannel", "close", Action::Method) => {
            let hub = s.storage.profile.broadcast.clone();
            s.messages.close_broadcast(&hub, receiver);
            Some(Return::Undefined)
        }
        ("MessageChannel", "constructor", Action::Construct) => State::create_channel(s, realm),
        ("MessageChannel", "port1", Action::Get) => State::port(s, receiver, 0),
        ("MessageChannel", "port2", Action::Get) => State::port(s, receiver, 1),
        ("MessagePort", "start", Action::Method) => {
            s.messages.start(receiver);
            Some(Return::Undefined)
        }
        ("MessagePort", "close", Action::Method) => {
            s.messages.close_port(receiver);
            Some(Return::Undefined)
        }
        ("Worker", "terminate", Action::Method) => {
            runtime_log!(Reporter::for_session(s), 1, "worker.terminate.requested", {"realm":realm,"handle":receiver});
            s.messages.release(receiver);
            Some(Return::Undefined)
        }
        ("DedicatedWorkerGlobalScope" | "WorkerGlobalScope", "close", Action::Method) => {
            runtime_log!(Reporter::for_session(s), 1, "worker.close.requested", {"realm":realm});
            s.messages.close();
            Some(Return::Undefined)
        }
        _ => None,
    }
}

impl crate::runtime::session::Session {
    pub(crate) fn worker_value(
        &mut self,
        call: Invocation<'_>,
    ) -> Option<crate::bridge::service::Output> {
        use crate::bridge::service::*;
        let Invocation {
            interface,
            key,
            window,
            receiver,
            cache,
            ..
        } = call;
        let interface = self.plan.name(interface);
        let key = self.plan.name(key);
        match (interface, key) {
            ("WorkerGlobalScope", "location" | "navigator" | "performance") => {
                let brand = match key {
                    "location" => "WorkerLocation",
                    "navigator" => "WorkerNavigator",
                    _ => "Performance",
                };
                self.global_singleton(brand, cache, receiver, window)
            }
            ("WorkerGlobalScope", "origin") => {
                self.output(Value::Text(self.messages.worker()?.origin.clone()))
            }
            ("DedicatedWorkerGlobalScope", "name") => {
                self.output(Value::Text(self.messages.worker()?.name.clone()))
            }
            _ => None,
        }
    }
}
