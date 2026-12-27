//! Fetch inputs and Web IDL actions shared by constructors and window.fetch.
//! All data passed to transport is a detached snapshot of these owner objects.
mod request;
mod response;
use super::{Action, Arg, Input, Inputs, Return, Session, result::Read};
use Input::*;
use pyv8c_web::{
    binary::Blob,
    http::{self, Guard, Headers, Request, Response, form_data::FormData},
    values::{Mode, Params},
};

pub(super) const BODY: Input = AsAny(&Nullable(&Union(&[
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

pub(super) fn signature(owner: &str, key: &str, action: Action) -> Option<Inputs> {
    use Action::*;
    Some(match (owner, key, action) {
        ("Headers", "constructor", Construct) => &[HEADER_INIT],
        ("Headers", "append" | "set", Method) => &[ByteString, ByteString],
        ("Headers", "delete" | "get" | "has", Method) => &[ByteString],
        ("Headers", "getSetCookie" | "keys" | "values" | "entries", Method) => &[],
        ("Headers", "forEach", Method) => &[Callable],
        ("Request", "constructor", Construct)
        | ("Window" | "WorkerGlobalScope", "fetch", Method) => request::INPUTS,
        (
            "Request",
            "method"
            | "url"
            | "destination"
            | "referrer"
            | "referrerPolicy"
            | "mode"
            | "credentials"
            | "cache"
            | "redirect"
            | "integrity"
            | "keepalive"
            | "isHistoryNavigation"
            | "isReloadNavigation"
            | "duplex",
            Get,
        ) => &[],
        ("Response", "constructor", Construct) => &[Optional(&BODY, None), RESPONSE_INIT],
        ("Response", "error", Static) => &[],
        ("Response", "redirect", Static) => &[Text, Optional(&Short, Some("302"))],
        ("Response", "json", Static) => &[Json, RESPONSE_INIT],
        ("Response", "status" | "statusText" | "ok" | "type" | "url" | "redirected", Get) => &[],
        ("Request" | "Response", "headers" | "bodyUsed", Get) => &[],
        (
            "Request" | "Response",
            "clone" | "arrayBuffer" | "bytes" | "text" | "json" | "blob" | "formData",
            Method,
        ) => &[],
        _ => return None,
    })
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
                .and_then(|(_, id)| session.services.base_uri(id))
        })
}

pub(super) fn body(session: &mut Session, arg: &Arg<'_>) -> Result<Option<Blob>, Return> {
    Ok(match arg {
        Arg::Missing => None,
        Arg::Text(s) => Some(Blob::from_bytes(
            String::from_utf16_lossy(s).into_bytes(),
            "text/plain;charset=UTF-8",
        )),
        Arg::Bytes(b) => Some(http::blob(b, "")),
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

pub(super) fn infer_type(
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

fn headers(session: &mut Session, key: &str, id: u64, args: &[Arg<'_>]) -> Option<Return> {
    if key == "constructor" {
        return Some(match parse_headers(args, Guard::None) {
            Ok((headers, [])) => Return::Bind(
                headers
                    .unwrap_or_else(|| Headers::new(Guard::None))
                    .object(),
            ),
            Err(err) => err,
            _ => return None,
        });
    }
    let headers = Headers::object_mut(session.objects.get_mut(&id)?)?;
    Some(match key {
        "keys" => Return::Iterator(http::cursor(Mode::Keys)),
        "values" => Return::Iterator(http::cursor(Mode::Values)),
        "entries" => Return::Iterator(http::cursor(Mode::Entries)),
        "forEach" => Return::ForEach(http::cursor(Mode::Entries)),
        "getSetCookie" => Return::Strings(headers.cookies().map(str::to_owned).collect()),
        _ => {
            let name = string(args.first()?).ok()?;
            if !http::token(&name) {
                return Some(Return::TypeError("Invalid header name"));
            }
            let result = match key {
                "has" => return Some(Return::Boolean(headers.get(&name).is_some())),
                "get" => {
                    return Some(match headers.get(&name) {
                        None => Return::Null,
                        Some(_) if name.eq_ignore_ascii_case("set-cookie") => {
                            text(&headers.cookies().collect::<Vec<_>>().join(", "))
                        }
                        Some(value) => text(value),
                    });
                }
                "append" => headers.append(&name, &string(args.get(1)?).ok()?),
                "set" => headers.set(&name, &string(args.get(1)?).ok()?),
                "delete" => headers.delete(&name),
                _ => return None,
            };
            result.map_or_else(Return::TypeError, |()| Return::Undefined)
        }
    })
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
    Headers::from_object(session.objects.get(&id)?)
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

pub(super) fn execute(
    session: &mut Session,
    owner: &str,
    key: &str,
    action: Action,
    receiver: u64,
    realm: u32,
    args: &[Arg<'_>],
) -> Option<Return> {
    if owner == "Headers" {
        return headers(session, key, receiver, args);
    }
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
