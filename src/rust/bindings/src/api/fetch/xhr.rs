use super::{
    self as http,
    network::{self, Outcome, Resources},
};
use crate::runtime::objects::Cleanup;
// XMLHttpRequest actions run one at a time: an event can abort/reopen the
// receiver, invalidating the rest of the original delivery before reentry.
use crate::bridge::arguments::{Action, Arg, Input, Inputs, Return, Session, result::Read};
use pyv8c_web::network::http::{
    MimeType, Request, Response, method, parse_mime_type, resolve, token,
};
use std::{
    collections::VecDeque,
    ffi::{CStr, c_char},
};

const TYPES: &[&str] = &["", "arraybuffer", "blob", "document", "json", "text"];
pub(crate) fn signature(owner: &str, key: &str, action: Action) -> Option<Inputs> {
    if owner != "XMLHttpRequest" {
        return None;
    }
    use Action::*;
    use Input::*;
    const CREDENTIAL: Input = Optional(&Nullable(&Text), Some("null"));
    const BODY: Input = Union(&[
        Native("Document"),
        Union(&[
            Native("Blob"),
            Union(&[Buffer, View]),
            Native("FormData"),
            Native("URLSearchParams"),
            Text,
        ]),
    ]);
    Some(match (key, action) {
        ("constructor", Construct)
        | ("abort" | "getAllResponseHeaders", Method)
        | (
            "readyState" | "response" | "responseText" | "responseType" | "responseURL" | "status"
            | "statusText" | "timeout" | "withCredentials" | "upload",
            Get,
        ) => &[],
        ("open", Method) => &[ByteString, Text, Overload(&Boolean), CREDENTIAL, CREDENTIAL],
        ("overrideMimeType", Method) => &[Text],
        ("send", Method) => &[Optional(&Nullable(&BODY), Some("null"))],
        ("setRequestHeader", Method) => &[ByteString, ByteString],
        ("getResponseHeader", Method) => &[ByteString],
        ("responseType", Set) => &[Enum("XMLHttpRequestResponseType", TYPES)],
        ("withCredentials", Set) => &[Boolean],
        ("timeout", Set) => &[Unsigned],
        _ => return None,
    })
}

#[derive(Default)]
pub(crate) struct Client {
    epoch: u64,
    state: u8,
    ticket: Option<u64>,
    request: Option<Request>,
    reply: Option<Response>,
    timeout: u32,
    credentials: bool,
    kind: &'static str,
    cached_blob: Option<u64>,
    override_mime: Option<MimeType>,
    upload: Option<u64>,
    upload_loaded: u64,
    upload_total: u64,
    upload_complete: bool,
}
impl Client {
    pub(crate) fn interrupt(&mut self) {
        if self.ticket.take().is_some() {
            self.clear();
        }
    }
    fn clear(&mut self) {
        self.state = 0;
        self.reply = None;
        self.request = None;
        self.cached_blob = None;
        self.upload_loaded = 0;
        self.upload_total = 0;
        self.upload_complete = false;
    }
    fn busy(&self) -> bool {
        self.ticket.is_some() || matches!(self.state, 2 | 3)
    }
    fn invalidate(&mut self, steps: &mut VecDeque<Step>) {
        if self.cached_blob.take().is_some() || (self.kind == "arraybuffer" && self.reply.is_some())
        {
            steps.push_back(Step::Invalidate(c"response"));
        }
        self.reply = None;
    }
    fn response(&mut self, s: &mut Session, key: &str) -> Return {
        if key == "responseText" && !matches!(self.kind, "" | "text") {
            return invalid();
        }
        if matches!(self.kind, "" | "text") {
            let bytes = self
                .reply
                .as_ref()
                .filter(|_| self.state >= 3)
                .and_then(|r| r.body.as_ref())
                .map_or(&[][..], |b| b.bytes());
            let parsed_ct = self
                .reply
                .as_ref()
                .and_then(|r| r.headers.get("content-type"))
                .and_then(parse_mime_type);
            let charset = self.override_mime.as_ref().map_or_else(
                || parsed_ct.as_ref().and_then(MimeType::charset),
                MimeType::charset,
            );
            return text(&pyv8c_web::primitives::encoding::decode_response_text(
                bytes, charset,
            ));
        }
        let Some(reply) = self.reply.as_ref().filter(|_| self.state == 4) else {
            return Return::Null;
        };
        let body = reply.body.clone().unwrap_or_default();
        match self.kind {
            "arraybuffer" => Return::Payload(Read::Buffer(body), self.epoch),
            "json" => {
                let bytes = body.bytes();
                let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
                let decoded = String::from_utf8_lossy(bytes);
                if serde_json::from_str::<serde::de::IgnoredAny>(&decoded).is_err() {
                    return Return::Null;
                }
                // Chrome materializes a fresh JSON result on each read.
                Return::Json(decoded.encode_utf16().collect())
            }
            "blob" => {
                let mime = self
                    .override_mime
                    .as_ref()
                    .map(|m| m.normalized.as_str())
                    .or_else(|| reply.headers.get("content-type"))
                    .unwrap_or("text/xml");
                let id = *self
                    .cached_blob
                    .get_or_insert_with(|| s.insert(body.into_body(mime).into_object()));
                Return::SameObject(id)
            }
            _ => Return::Null,
        }
    }
}

pub(crate) fn progress(s: &Session, id: u64) -> Option<(u64, Option<u64>)> {
    if let Some(c) = s
        .timelines
        .values()
        .find_map(|t| t.resources.clients.get(&id))
    {
        let Some(reply) = &c.reply else {
            return Some((0, None));
        };
        let loaded = if c.state >= 3 {
            reply.body.as_ref().map_or(0, |b| b.bytes().len() as u64)
        } else {
            0
        };
        let total = reply
            .headers
            .get("content-length")
            .and_then(|v| v.parse().ok())
            .filter(|&n| n > 0);
        return Some((loaded, total));
    }
    let c = s
        .timelines
        .values()
        .flat_map(|t| t.resources.clients.values())
        .find(|c| c.upload == Some(id))?;
    Some((
        c.upload_loaded,
        (c.upload_total > 0).then_some(c.upload_total),
    ))
}
fn invalid() -> Return {
    Return::Exception("InvalidStateError", "Invalid request state")
}
fn text(v: &str) -> Return {
    Return::Text(v.encode_utf16().collect())
}
fn resources(s: &mut Session, realm: u32) -> Option<&mut Resources> {
    Some(&mut s.timelines.get_mut(&realm)?.resources)
}

pub(crate) fn execute(
    s: &mut Session,
    key: &str,
    action: Action,
    id: u64,
    realm: u32,
    args: &[Arg<'_>],
) -> Option<Return> {
    if action == Action::Construct {
        if !s.timelines.contains_key(&realm) {
            return Some(invalid());
        }
        let id = s.insert_owned(
            Cleanup::Xhr(realm),
            pyv8c_web::runtime::events::target_for("XMLHttpRequest"),
        );
        resources(s, realm)?.clients.insert(id, Client::default());
        return Some(Return::Bound(id));
    }
    // The client was registered in its constructor's Realm. A borrowed method
    // must never create a second client or resurrect a retired document.
    let Some(Cleanup::Xhr(realm)) = s.objects.cleanup(id) else {
        return Some(invalid());
    };
    let Some(mut client) = resources(s, realm).and_then(|r| r.clients.remove(&id)) else {
        return Some(invalid());
    };
    let result = operate(s, realm, id, &mut client, key, args);
    resources(s, realm)?.clients.insert(id, client);
    result
}

fn operate(
    s: &mut Session,
    realm: u32,
    id: u64,
    c: &mut Client,
    key: &str,
    args: &[Arg<'_>],
) -> Option<Return> {
    let mut steps = VecDeque::new();
    match (key, args) {
        ("open", [Arg::Text(raw), Arg::Text(url), async_mode, user, password]) => {
            let raw = String::from_utf16_lossy(raw);
            if !token(&raw) {
                return Some(Return::Exception("SyntaxError", "Invalid HTTP method"));
            }
            let Ok(method) = method(&raw) else {
                return Some(Return::Exception("SecurityError", "Forbidden HTTP method"));
            };
            let base = s
                .timelines
                .get(&realm)?
                .window
                .and_then(|(_, doc)| s.dom.base_uri(doc))
                .or_else(|| s.messages.worker().map(|w| w.url.clone()));
            let Ok(mut url) = resolve(&String::from_utf16_lossy(url), base.as_deref()) else {
                return Some(Return::Exception("SyntaxError", "Invalid URL"));
            };
            if matches!(async_mode, Arg::Boolean(false))
                || !matches!((user, password), (Arg::Missing, Arg::Missing))
            {
                return Some(Return::Exception(
                    "NotSupportedError",
                    "Synchronous requests and URL credentials are not supported",
                ));
            }
            url.set_fragment(None);
            let mut request = Request::new(url.into());
            request.method = method;
            if let Some(ticket) = c.ticket.take() {
                resources(s, realm)?.cancel(ticket);
                steps.push_back(Step::Release(ticket));
            }
            c.invalidate(&mut steps);
            if c.state != 1 {
                steps.push_back(Step::State(1));
            }
            c.epoch = s.allocate_id();
            c.state = 1;
            c.request = Some(request);
        }
        ("setRequestHeader", [Arg::Text(key), Arg::Text(value)]) => {
            if c.busy() || c.state != 1 {
                return Some(invalid());
            }
            if let Err(message) = c.request.as_mut()?.headers.append(
                &String::from_utf16_lossy(key),
                &String::from_utf16_lossy(value),
            ) {
                return Some(Return::Exception("SyntaxError", message));
            }
        }
        ("send", [input]) => {
            if c.busy() || c.state != 1 {
                return Some(invalid());
            }
            let mut request = c.request.as_ref()?.clone();
            if c.credentials {
                request.credentials = "include";
            }
            let mut upload_total = 0u64;
            if !matches!(request.method.as_str(), "GET" | "HEAD") {
                match http::body(s, input) {
                    Ok(Some(body)) => {
                        if let Err(e) = http::infer_type(s, &mut request.headers, &body, input) {
                            return Some(e);
                        }
                        upload_total = body.bytes().len() as u64;
                        request.body = Some(body);
                    }
                    Err(e) => return Some(e),
                    _ => {}
                }
            }
            let ticket = network::send(s, realm, id, request, c.timeout)?;
            c.request = None;
            c.ticket = Some(ticket);
            c.upload_total = upload_total;
            c.upload_loaded = 0;
            c.upload_complete = false;
            steps.extend([Step::Retain(ticket), Step::Event(c"loadstart")]);
            if upload_total > 0 {
                steps.push_back(Step::UploadEvent(c"loadstart"));
            }
        }
        ("overrideMimeType", [Arg::Text(raw)]) => {
            if c.state >= 3 {
                return Some(invalid());
            }
            let mime = String::from_utf16_lossy(raw);
            c.override_mime = Some(parse_mime_type(&mime).unwrap_or_else(|| MimeType {
                essence: "application/octet-stream".into(),
                normalized: "application/octet-stream".into(),
                params: Vec::new(),
            }));
            return Some(Return::Undefined);
        }
        ("upload", []) => {
            let upload_id = *c.upload.get_or_insert_with(|| {
                s.insert(pyv8c_web::runtime::events::target_for(
                    "XMLHttpRequestUpload",
                ))
            });
            return Some(Return::SameObject(upload_id));
        }
        ("abort", []) => {
            let active = c.busy();
            if let Some(ticket) = c.ticket.take() {
                resources(s, realm)?.cancel(ticket);
                steps.push_back(Step::Release(ticket));
            }
            c.epoch = s.allocate_id();
            c.invalidate(&mut steps);
            if active {
                steps.push_back(Step::State(4));
                if c.upload_total > 0 && !c.upload_complete {
                    c.upload_complete = true;
                    steps.extend([Step::UploadEvent(c"abort"), Step::UploadEvent(c"loadend")]);
                }
                steps.extend([Step::Event(c"abort"), Step::Event(c"loadend"), Step::Reset]);
            } else if c.state == 4 {
                c.clear();
            }
        }
        ("readyState", []) => return Some(Return::Number(c.state.into())),
        ("responseType", []) => return Some(text(c.kind)),
        ("responseType", [Arg::Missing]) => return Some(Return::Undefined),
        ("responseType", [Arg::Enum(index)]) => {
            if c.state >= 3 {
                return Some(invalid());
            }
            c.kind = *TYPES.get(*index as usize)?;
        }
        ("timeout", []) => return Some(Return::Number(c.timeout.into())),
        ("timeout", [Arg::Number(value)]) => {
            c.timeout = (value.trunc() % 4294967296.0) as i64 as u32
        }
        ("withCredentials", []) => return Some(Return::Boolean(c.credentials)),
        ("withCredentials", [Arg::Boolean(value)]) => {
            if c.busy() || c.state > 1 {
                return Some(invalid());
            }
            c.credentials = *value;
        }
        ("response" | "responseText", []) => return Some(c.response(s, key)),
        ("status", []) => {
            return Some(Return::Number(
                c.reply.as_ref().map_or(0, |r| r.status).into(),
            ));
        }
        ("responseURL", []) => return Some(text(c.reply.as_ref().map_or("", |r| &r.url))),
        ("statusText", []) => return Some(text(c.reply.as_ref().map_or("", |r| &r.status_text))),
        ("getResponseHeader", [Arg::Text(name)]) => {
            let name = String::from_utf16_lossy(name);
            return Some(
                c.reply
                    .as_ref()
                    .and_then(|r| r.headers.get(&name))
                    .map_or(Return::Null, text),
            );
        }
        ("getAllResponseHeaders", []) => {
            let Some(reply) = &c.reply else {
                return Some(text(""));
            };
            let mut result = String::new();
            for (name, value) in reply.headers.entries() {
                result.push_str(name);
                result.push_str(": ");
                result.push_str(value);
                result.push_str("\r\n");
            }
            return Some(text(&result));
        }
        _ => return None,
    }
    dispatch(s, realm, id, c.epoch, steps)
}

enum Step {
    Retain(u64),
    Release(u64),
    Invalidate(&'static CStr),
    State(u8),
    Event(&'static CStr),
    UploadLoaded,
    UploadEvent(&'static CStr),
    Reset,
}
pub(crate) struct Dispatch {
    target: u64,
    epoch: u64,
    steps: VecDeque<Step>,
}
fn dispatch(
    s: &mut Session,
    realm: u32,
    target: u64,
    epoch: u64,
    steps: VecDeque<Step>,
) -> Option<Return> {
    if steps.is_empty() {
        return Some(Return::Undefined);
    }
    let id = s.allocate_id();
    resources(s, realm)?.actions.insert(
        id,
        Dispatch {
            target,
            epoch,
            steps,
        },
    );
    Some(Return::Actions(realm, id))
}

pub(crate) fn complete(
    s: &mut Session,
    realm: u32,
    target: u64,
    ticket: u64,
    outcome: Outcome,
) -> Option<Return> {
    let c = resources(s, realm)?.clients.get_mut(&target)?;
    if c.ticket != Some(ticket) {
        return None;
    }
    c.ticket = None;
    let mut steps = VecDeque::from([Step::Release(ticket)]);
    let event = match outcome {
        Ok(reply) => {
            if c.upload_total > 0 && !c.upload_complete {
                c.upload_complete = true;
                steps.extend([
                    Step::UploadLoaded,
                    Step::UploadEvent(c"progress"),
                    Step::UploadEvent(c"load"),
                    Step::UploadEvent(c"loadend"),
                ]);
            }
            steps.push_back(Step::State(2));
            if reply.body.as_ref().is_some_and(|b| !b.bytes().is_empty()) {
                steps.extend([Step::State(3), Step::Event(c"progress")]);
            }
            c.reply = Some(reply);
            c"load"
        }
        Err(network::Failure::Timeout) => {
            if c.upload_total > 0 && !c.upload_complete {
                c.upload_complete = true;
                steps.extend([Step::UploadEvent(c"timeout"), Step::UploadEvent(c"loadend")]);
            }
            c"timeout"
        }
        Err(_) => {
            if c.upload_total > 0 && !c.upload_complete {
                c.upload_complete = true;
                steps.extend([Step::UploadEvent(c"error"), Step::UploadEvent(c"loadend")]);
            }
            c"error"
        }
    };
    steps.extend([Step::State(4), Step::Event(event), Step::Event(c"loadend")]);
    let epoch = c.epoch;
    dispatch(s, realm, target, epoch, steps)
}

#[derive(Default)]
#[repr(u32)]
enum Kind {
    #[default]
    Done,
    Retain,
    Release,
    Dispatch,
    Invalidate,
}
#[derive(Default)]
#[repr(C)]
struct EngineAction {
    kind: Kind,
    target: u64,
    ticket: u64,
    name: *const c_char,
}
const _: () = assert!(size_of::<EngineAction>() == 32);

#[unsafe(no_mangle)]
extern "C" fn bindings_next_action(
    s: &mut Session,
    realm: u32,
    sequence: u64,
    out: *mut EngineAction,
) -> bool {
    crate::reply(out, || {
        let mut next = EngineAction::default();
        // A listener can remove or navigate the owning frame before resuming.
        let Some(resources) = resources(s, realm) else {
            return Some(next);
        };
        let Some(dispatch) = resources.actions.get_mut(&sequence) else {
            return Some(next);
        };
        let c = resources.clients.get_mut(&dispatch.target)?;
        if dispatch.epoch == c.epoch {
            while let Some(step) = dispatch.steps.pop_front() {
                next.target = dispatch.target;
                match step {
                    Step::Retain(ticket) => {
                        next.kind = Kind::Retain;
                        next.ticket = ticket;
                    }
                    Step::Release(ticket) => {
                        next.kind = Kind::Release;
                        next.ticket = ticket;
                    }
                    Step::Invalidate(name) => {
                        next.kind = Kind::Invalidate;
                        next.name = name.as_ptr();
                    }
                    Step::Event(name) => {
                        next.kind = Kind::Dispatch;
                        next.name = name.as_ptr();
                    }
                    Step::UploadLoaded => {
                        c.upload_loaded = c.upload_total;
                        continue;
                    }
                    Step::UploadEvent(name) => {
                        let Some(upload) = c.upload else {
                            continue;
                        };
                        next.kind = Kind::Dispatch;
                        next.target = upload;
                        next.name = name.as_ptr();
                    }
                    Step::State(state) => {
                        c.state = state;
                        next.kind = Kind::Dispatch;
                        next.name = c"readystatechange".as_ptr();
                    }
                    Step::Reset => c.clear(),
                }
                break;
            }
        }
        if matches!(next.kind, Kind::Done) || dispatch.steps.is_empty() {
            resources.actions.remove(&sequence);
        }
        Some(next)
    })
}
