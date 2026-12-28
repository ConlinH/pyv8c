use super::*;

pub(crate) fn signature(owner: &str, key: &str, action: Action) -> Option<Inputs> {
    use Action::*;
    Some(match (owner, key, action) {
        ("Headers", "constructor", Construct) => &[HEADER_INIT],
        ("Headers", "append" | "set", Method) => &[ByteString, ByteString],
        ("Headers", "delete" | "get" | "has", Method) => &[ByteString],
        ("Headers", "getSetCookie" | "keys" | "values" | "entries", Method) => &[],
        ("Headers", "forEach", Method) => &[Callable],
        _ => return None,
    })
}

pub(crate) fn execute(
    session: &mut Session,
    key: &str,
    id: u64,
    args: &[Arg<'_>],
) -> Option<Return> {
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
    let headers = session.objects.project_mut(id, Headers::object_mut)?;
    Some(match key {
        "keys" => Return::Iterator(pyv8c_web::network::http::cursor(Mode::Keys)),
        "values" => Return::Iterator(pyv8c_web::network::http::cursor(Mode::Values)),
        "entries" => Return::Iterator(pyv8c_web::network::http::cursor(Mode::Entries)),
        "forEach" => Return::ForEach(pyv8c_web::network::http::cursor(Mode::Entries)),
        "getSetCookie" => Return::Strings(headers.cookies().map(str::to_owned).collect()),
        _ => {
            let name = string(args.first()?).ok()?;
            if !pyv8c_web::network::http::token(&name) {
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
