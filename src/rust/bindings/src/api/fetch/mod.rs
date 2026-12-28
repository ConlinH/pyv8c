//! Fetch inputs and Web IDL actions shared by constructors and window.fetch.
//! All data passed to transport is a detached snapshot of these owner objects.
// Request and Response share the getter shape, not their payload types.
macro_rules! getters {
    ($kind:ident, $item:ident; $($name:pat => $value:expr),+ $(,)?) => {
        crate::api::members! {
            $((stringify!($kind), $name, Action::Get) => (&[], |s, id, _, _| {
                let $item = s.objects.typed::<$kind>(id)?;
                let _ = $item;
                Some($value)
            })),+
        }
    };
}

pub(crate) mod headers;
pub(crate) mod request;
pub(crate) mod response;
use crate::bridge::arguments::{Action, Arg, Input, Inputs, Return, Session, result::Read};
use Input::*;
use pyv8c_web::{
    network::http::{Guard, Headers, Request, Response, form_data::FormData},
    primitives::binary::Blob,
    primitives::values::{Mode, Params},
};

pub(crate) const BODY: Input = AsAny(&Nullable(&Union(&[
    Buffer,
    View,
    Native("Blob"),
    Native("FormData"),
    Native("URLSearchParams"),
    Text,
])));
const HEADER_INIT: Input = Optional(
    &Union(&[Sequence(&Sequence(&ByteString)), ByteRecord]),
    None,
);
const RESPONSE_INIT: Input = Dictionary(
    "ResponseInit",
    &[
        ("headers", HEADER_INIT),
        ("status", Optional(&Short, Some("200"))),
        ("statusText", Optional(&ByteString, Some(r#""""#))),
    ],
);

pub(crate) fn signature(owner: &str, key: &str, action: Action) -> Option<Inputs> {
    use Action::*;
    match (owner, key, action) {
        ("Request" | "Response", "headers" | "bodyUsed", Get) => Some(&[]),
        (
            "Request" | "Response",
            "clone" | "arrayBuffer" | "bytes" | "text" | "json" | "blob" | "formData",
            Method,
        ) => Some(&[]),
        _ => None,
    }
}

fn text(value: &str) -> Return {
    Return::Text(value.encode_utf16().collect())
}
fn string(arg: &Arg<'_>) -> Result<String, Return> {
    if let Arg::Text(units) = arg {
        Ok(String::from_utf16_lossy(units))
    } else {
        Err(Return::TypeError("Expected a string"))
    }
}
fn document(session: &Session, realm: u32) -> Option<String> {
    session
        .messages
        .worker()
        .map(|w| w.url.clone())
        .or_else(|| {
            session
                .timelines
                .get(&realm)?
                .window
                .and_then(|(_, id)| session.dom.base_uri(id))
        })
}

pub(crate) fn body(session: &mut Session, arg: &Arg<'_>) -> Result<Option<Blob>, Return> {
    Ok(match arg {
        Arg::Missing => None,
        Arg::Text(s) => Some(Blob::from_bytes(
            String::from_utf16_lossy(s).into_bytes(),
            "text/plain;charset=UTF-8",
        )),
        Arg::Bytes(b) => Some(pyv8c_web::network::http::blob(b, "")),
        Arg::Handle(id) => {
            let item = session
                .objects
                .get_mut(id)
                .ok_or(Return::TypeError("Stale body"))?;
            if let Some(params) = Params::from_object(item) {
                Some(Blob::from_bytes(
                    params.serialize().into_bytes(),
                    "application/x-www-form-urlencoded;charset=UTF-8",
                ))
            } else if let Some(fd) = FormData::from_object(item) {
                let (ct, bytes) = fd.serialize_multipart();
                Some(Blob::from_bytes(bytes, &ct))
            } else {
                Some(
                    Blob::get(item)
                        .ok_or(Return::TypeError("Unsupported body"))?
                        .clone(),
                )
            }
        }
        _ => return Err(Return::TypeError("Invalid body")),
    })
}

pub(crate) fn infer_type(
    session: &Session,
    headers: &mut Headers,
    body: &Blob,
    input: &Arg<'_>,
) -> Result<(), Return> {
    if headers.get("content-type").is_some() || body.mime().is_empty() {
        return Ok(());
    }
    let mime = match input {
        Arg::Text(_) => "text/plain;charset=UTF-8",
        Arg::Handle(id)
            if session
                .objects
                .get(id)
                .is_some_and(|o| o.supports("URLSearchParams")) =>
        {
            "application/x-www-form-urlencoded;charset=UTF-8"
        }
        _ => body.mime(),
    };
    headers
        .append("content-type", mime)
        .map_err(Return::TypeError)
}

fn parse_headers<'a>(
    args: &'a [Arg<'a>],
    guard: Guard,
) -> Result<(Option<Headers>, &'a [Arg<'a>]), Return> {
    let bad = || Return::TypeError("Invalid headers initializer");
    let (first, rest) = args.split_first().ok_or_else(bad)?;
    if matches!(first, Arg::Missing) {
        return Ok((None, rest));
    }
    let Arg::Group(n) = first else {
        return Err(bad());
    };
    let (mut pairs, rest) = rest.split_at_checked(*n).ok_or_else(bad)?;
    let mut headers = Headers::new(guard);
    while !pairs.is_empty() {
        let [Arg::Group(2), key, value, tail @ ..] = pairs else {
            return Err(Return::TypeError("Expected a name-value pair"));
        };
        headers
            .append(&string(key)?, &string(value)?)
            .map_err(Return::TypeError)?;
        pairs = tail;
    }
    Ok((Some(headers), rest))
}

// Move the header list into its [SameObject] wrapper on first access. The
// wrapper's private edge retains it, and the original stores only its ID.
fn expose(session: &mut Session, id: u64) -> Option<Return> {
    let object = session.objects.get_mut(&id)?;
    let (headers, exposed) = if let Some(r) = Request::object_mut(object) {
        (&mut r.headers, r.headers_id)
    } else {
        let r = Response::object_mut(object)?;
        (&mut r.headers, r.headers_id)
    };
    if let Some(handle) = exposed {
        return Some(Return::SameObject(handle));
    }
    let headers = std::mem::replace(headers, Headers::new(Guard::None));
    let handle = session.insert(headers.object());
    let object = session.objects.get_mut(&id)?;
    if let Some(r) = Request::object_mut(object) {
        r.headers_id = Some(handle);
    } else {
        Response::object_mut(object)?.headers_id = Some(handle);
    }
    Some(Return::SameObject(handle))
}

fn list(session: &Session, id: u64) -> Option<&Headers> {
    session.objects.typed::<Headers>(id)
}

fn consume(session: &mut Session, key: &str, id: u64) -> Option<Return> {
    let object = session.objects.get_mut(&id)?;
    let (body, used, headers, headers_id) = if let Some(r) = Request::object_mut(object) {
        (&mut r.body, &mut r.used, &r.headers, r.headers_id)
    } else {
        let r = Response::object_mut(object)?;
        (&mut r.body, &mut r.used, &r.headers, r.headers_id)
    };
    if key == "bodyUsed" {
        return Some(Return::Boolean(*used));
    }
    if *used {
        return Some(Return::TypeError("Body has already been consumed"));
    }
    *used = body.is_some();
    let body = body.take().unwrap_or_default();
    Some(match key {
        "text" => Return::Text(body.text()),
        "json" => Return::Json(body.text()),
        "arrayBuffer" => Return::Payload(Read::Buffer(body), 0),
        "bytes" => Return::Payload(Read::Bytes(body), 0),
        "blob" => {
            let mime = if let Some(h) = headers_id {
                list(session, h)?
            } else {
                headers
            }
            .get("content-type")
            .unwrap_or_default();
            let blob = body.into_body(mime);
            Return::Object(session.insert(blob.into_object()))
        }
        "formData" => {
            let ct = if let Some(h) = headers_id {
                list(session, h)?
            } else {
                headers
            }
            .get("content-type");
            match FormData::parse_body(body.bytes(), ct) {
                Ok(fd) => Return::Object(session.insert(fd.object())),
                Err(msg) => Return::TypeError(msg),
            }
        }
        _ => return None,
    })
}

pub(crate) fn execute(
    session: &mut Session,
    owner: &str,
    key: &str,
    action: Action,
    receiver: u64,
    realm: u32,
    args: &[Arg<'_>],
) -> Option<Return> {
    if key == "headers" {
        return expose(session, receiver);
    }
    if !matches!(action, Action::Construct | Action::Static)
        && matches!(
            key,
            "bodyUsed" | "text" | "json" | "bytes" | "arrayBuffer" | "blob" | "formData"
        )
    {
        return consume(session, key, receiver);
    }
    match owner {
        "Window" | "WorkerGlobalScope" | "Request" => {
            request::execute(session, key, receiver, realm, args)
        }
        "Response" => response::execute(session, key, action, receiver, realm, args),
        _ => None,
    }
}
pub(crate) mod network;
pub(crate) mod xhr;
