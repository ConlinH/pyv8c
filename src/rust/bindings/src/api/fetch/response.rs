use super::*;

getters! { Response, response;
    "type" => text(response.kind),
    "status" => Return::Number(f64::from(response.status)),
    "statusText" => text(&response.status_text),
    "url" => text(&response.url),
    "redirected" => Return::Boolean(response.redirected),
    "ok" => Return::Boolean((200..=299).contains(&response.status)),
}

pub(crate) fn signature(owner: &str, key: &str, action: Action) -> Option<Inputs> {
    use Action::*;
    Some(match (owner, key, action) {
        ("Response", "constructor", Construct) => &[Optional(&BODY, None), RESPONSE_INIT],
        ("Response", "error", Static) => &[],
        ("Response", "redirect", Static) => &[Text, Optional(&Short, Some("302"))],
        ("Response", "json", Static) => &[Json, RESPONSE_INIT],
        _ => return None,
    })
}

fn status(value: &Arg<'_>) -> Result<u16, Return> {
    let Arg::Number(number) = value else {
        return Err(Return::TypeError("Expected a status"));
    };
    Ok((number.trunc() % 65536.0) as i32 as u16)
}

fn create(
    session: &mut Session,
    realm: u32,
    key: &str,
    args: &[Arg<'_>],
) -> Result<pyv8c_web::object::Object, Return> {
    let bad = || Return::TypeError("Invalid response options");
    if key == "error" {
        return Ok(Response::error());
    }
    if key == "redirect" {
        let [input, code] = args else {
            return Err(bad());
        };
        let url =
            pyv8c_web::network::http::resolve(&string(input)?, document(session, realm).as_deref())
                .map_err(Return::TypeError)?;
        let status = status(code)?;
        if !matches!(status, 301 | 302 | 303 | 307 | 308) {
            return Err(Return::RangeError("Invalid redirect status"));
        }
        let mut headers = Headers::new(Guard::Response);
        headers
            .append("location", url.as_str())
            .map_err(Return::TypeError)?;
        headers.freeze();
        return Ok(Response::new(status, String::new(), headers, None).object());
    }
    let [input, fields @ .., code, reason] = args else {
        return Err(bad());
    };
    let status = status(code)?;
    if !(200..=599).contains(&status) {
        return Err(Return::RangeError("Invalid response status"));
    }
    let reason = string(reason)?;
    if reason
        .chars()
        .any(|c| c != '\t' && (c < ' ' || c == '\u{7f}'))
    {
        return Err(Return::TypeError("Invalid status text"));
    }
    let (headers, []) = parse_headers(fields, Guard::Response)? else {
        return Err(bad());
    };
    let mut headers = headers.unwrap_or_else(|| Headers::new(Guard::Response));
    let (body, body_stream) = if key == "json" {
        if headers.get("content-type").is_none() {
            headers
                .append("content-type", "application/json")
                .map_err(Return::TypeError)?;
        }
        (
            Some(Blob::from_bytes(
                string(input)?.into_bytes(),
                "application/json",
            )),
            None,
        )
    } else if let Some(sid) = stream_body_id(session, input) {
        if crate::api::streams::is_unusable_readable(session, sid) {
            return Err(Return::TypeError("ReadableStream is locked or disturbed"));
        }
        (None, Some(sid))
    } else {
        let body = body(session, input)?;
        if let Some(b) = body.as_ref() {
            infer_type(session, &mut headers, b, input)?;
        }
        (body, None)
    };
    if (body.is_some() || body_stream.is_some()) && matches!(status, 204 | 205 | 304) {
        return Err(Return::TypeError("Response status does not permit a body"));
    }
    let mut response = Response::new(status, reason, headers, body);
    response.body_stream = body_stream;
    Ok(response.object())
}

pub(crate) fn execute(
    session: &mut Session,
    key: &str,
    action: Action,
    id: u64,
    realm: u32,
    args: &[Arg<'_>],
) -> Option<Return> {
    if matches!(action, Action::Construct | Action::Static) {
        return Some(match create(session, realm, key, args) {
            Err(e) => e,
            Ok(value) if action == Action::Construct => Return::Bind(value),
            Ok(value) => Return::Object(session.insert(value)),
        });
    }
    let response = session.objects.typed::<Response>(id)?;
    Some(match key {
        "clone" if response.used => Return::TypeError("Response body already consumed"),
        "clone" => {
            let mut clone = response.clone();
            if let Some(h) = clone.headers_id.take() {
                clone.headers = list(session, h)?.clone();
            }
            Return::Object(session.insert(clone.object()))
        }
        _ => return None,
    })
}
