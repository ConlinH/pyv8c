use super::*;

getters! { Request, request;
    "method" => text(&request.method),
    "url" => text(&request.url),
    "destination" => text(""),
    "referrer" => text(&request.referrer),
    "referrerPolicy" => text(request.referrer_policy),
    "mode" => text(request.mode),
    "credentials" => text(request.credentials),
    "cache" => text(request.cache),
    "redirect" => text(request.redirect),
    "integrity" => text(&request.integrity),
    "keepalive" => Return::Boolean(request.keepalive),
    "isHistoryNavigation" | "isReloadNavigation" => Return::Boolean(false),
    "duplex" => text("half"),
}

pub(crate) fn signature(owner: &str, key: &str, action: Action) -> Option<Inputs> {
    use Action::*;
    Some(match (owner, key, action) {
        ("Request", "constructor", Construct)
        | ("Window" | "WorkerGlobalScope", "fetch", Method) => INPUTS,
        _ => return None,
    })
}

const CACHE: &[&str] = &[
    "default",
    "no-store",
    "reload",
    "no-cache",
    "force-cache",
    "only-if-cached",
];
const CREDENTIALS: &[&str] = &["omit", "same-origin", "include"];
const MODE: &[&str] = &["navigate", "same-origin", "no-cors", "cors"];
const REDIRECT: &[&str] = &["follow", "error", "manual"];
const POLICY: &[&str] = &[
    "",
    "no-referrer",
    "no-referrer-when-downgrade",
    "same-origin",
    "origin",
    "strict-origin",
    "origin-when-cross-origin",
    "strict-origin-when-cross-origin",
    "unsafe-url",
];

pub(super) const INPUTS: Inputs = &[
    Union(&[Native("Request"), Text]),
    SubsetDictionary(
        "RequestInit",
        &[
            ("body", Optional(&BODY, None)),
            ("cache", Optional(&Enum("RequestCache", CACHE), None)),
            (
                "credentials",
                Optional(&Enum("RequestCredentials", CREDENTIALS), None),
            ),
            ("duplex", Optional(&Enum("RequestDuplex", &["half"]), None)),
            ("headers", HEADER_INIT),
            ("integrity", Optional(&Text, None)),
            ("keepalive", Optional(&Boolean, None)),
            ("method", Optional(&ByteString, None)),
            ("mode", Optional(&Enum("RequestMode", MODE), None)),
            (
                "priority",
                Optional(&Enum("FetchPriority", &["low", "auto", "high"]), None),
            ),
            (
                "redirect",
                Optional(&Enum("RequestRedirect", REDIRECT), None),
            ),
            ("referrer", Optional(&Text, None)),
            (
                "referrerPolicy",
                Optional(&Enum("ReferrerPolicy", POLICY), None),
            ),
            ("signal", Optional(&Nullable(&Native("AbortSignal")), None)),
        ],
    ),
];

fn snapshot(session: &Session, id: u64) -> Option<Request> {
    let mut request = session.objects.typed::<Request>(id)?.clone();
    if let Some(handle) = request.headers_id.take() {
        request.headers = list(session, handle)?.clone();
    }
    Some(request)
}

fn choice(
    arg: &Arg<'_>,
    items: &'static [&'static str],
    out: &mut &'static str,
) -> Result<(), Return> {
    if let Arg::Enum(index) = arg {
        *out = items
            .get(*index as usize)
            .ok_or(Return::TypeError("Invalid request option"))?;
    }
    Ok(())
}

fn create(session: &mut Session, realm: u32, args: &[Arg<'_>]) -> Result<Request, Return> {
    let bad = || Return::TypeError("Invalid request options");
    let [
        input,
        body_arg,
        cache,
        credentials,
        _duplex,
        tail @ ..,
        integrity,
        keepalive,
        method,
        mode,
        _priority,
        redirect,
        referrer,
        policy,
        signal,
    ] = args
    else {
        return Err(bad());
    };
    let mut request = match input {
        Arg::Handle(id) => snapshot(session, *id).ok_or_else(bad)?,
        _ => Request::parse(&string(input)?, document(session, realm).as_deref())
            .map_err(Return::TypeError)?,
    };
    choice(mode, MODE, &mut request.mode)?;
    choice(cache, CACHE, &mut request.cache)?;
    choice(credentials, CREDENTIALS, &mut request.credentials)?;
    choice(redirect, REDIRECT, &mut request.redirect)?;
    choice(policy, POLICY, &mut request.referrer_policy)?;
    if let Arg::Handle(id) = signal {
        // Explicit null breaks inheritance; an omitted field preserves it.
        request.signal = (*id != 0).then_some(*id);
    }
    if let Arg::Boolean(flag) = keepalive {
        request.keepalive = *flag;
    }
    if let Arg::Text(_) = method {
        request.method =
            pyv8c_web::network::http::method(&string(method)?).map_err(Return::TypeError)?;
    }
    if let Arg::Text(_) = integrity {
        request.integrity = string(integrity)?;
    }
    if let Arg::Text(_) = referrer {
        let value = string(referrer)?;
        let base = document(session, realm);
        request.referrer = if value.is_empty() {
            value
        } else {
            let url = pyv8c_web::network::http::resolve(&value, base.as_deref())
                .map_err(Return::TypeError)?;
            if session
                .dom
                .loading
                .origin(realm)
                .or_else(|| session.messages.worker().map(|w| w.origin.as_str()))
                .and_then(|s| pyv8c_web::network::http::resolve(s, None).ok())
                .is_some_and(|doc| doc.origin() == url.origin())
            {
                url.into()
            } else {
                "about:client".into()
            }
        };
    }
    let guard = if request.mode == "no-cors" {
        Guard::NoCors
    } else {
        Guard::Request
    };
    let (headers, []) = parse_headers(tail, guard)? else {
        return Err(bad());
    };
    if let Some(headers) = headers {
        request.headers = headers;
    } else if !matches!(mode, Arg::Missing) {
        let mut filtered = Headers::new(guard);
        for (k, v) in request.headers.entries() {
            filtered.append(k, v).map_err(Return::TypeError)?;
        }
        request.headers = filtered;
    }
    let supplied_stream = stream_body_id(session, body_arg);
    let (supplied, inherit) = if let Some(sid) = supplied_stream {
        if matches!(_duplex, Arg::Missing) {
            return Err(Return::TypeError(
                "The `duplex` member must be specified for a request with a streaming body",
            ));
        }
        if crate::api::streams::is_unusable_readable(session, sid) {
            return Err(Return::TypeError("ReadableStream is locked or disturbed"));
        }
        request.body = None;
        request.body_stream = Some(sid);
        request.used = false;
        (None, false)
    } else {
        let supplied = body(session, body_arg)?;
        let inherit = supplied.is_none();
        if let Some(body) = supplied.as_ref() {
            infer_type(session, &mut request.headers, body, body_arg)?;
            request.body = Some(body.clone());
            request.body_stream = None;
            request.used = false;
        }
        (supplied, inherit)
    };
    let _ = supplied;
    request.validate().map_err(Return::TypeError)?;
    if request.used {
        return Err(Return::TypeError("Request body already consumed"));
    }
    if inherit
        && let Some(sid) = request.body_stream
        && crate::api::streams::is_unusable_readable(session, sid)
    {
        return Err(Return::TypeError("ReadableStream is locked or disturbed"));
    }
    // Disturb only after all fallible validation; clone() uses snapshot directly.
    if inherit
        && (request.body.is_some() || request.body_stream.is_some())
        && let Arg::Handle(source) = input
    {
        let source = session
            .objects
            .get_mut(source)
            .and_then(Request::object_mut)
            .ok_or_else(bad)?;
        source.body = None;
        source.body_stream = None;
        source.used = true;
    }
    Ok(request)
}

pub(crate) fn execute(
    session: &mut Session,
    key: &str,
    id: u64,
    realm: u32,
    args: &[Arg<'_>],
) -> Option<Return> {
    if matches!(key, "fetch" | "constructor") {
        let request = match create(session, realm, args) {
            Ok(r) => r,
            Err(e) => return Some(e),
        };
        if key == "fetch" {
            return super::network::fetch(session, realm, request);
        }
        return Some(Return::Bind(request.object()));
    }
    let request = session.objects.typed::<Request>(id)?;
    Some(match key {
        "clone" if request.used => Return::TypeError("Request body already consumed"),
        "clone" => Return::Object(session.insert(snapshot(session, id)?.object())),
        _ => return None,
    })
}
