//! URL ↔ searchParams associations are local to the bindings session. V8
//! retains the [SameObject] list; holding only the list does not root the URL.
use crate::bridge::arguments::{Action, Arg, Input, Inputs, Return, Session};
use pyv8c_web::primitives::values::{Address, Mode, Params, cursor};

pub(crate) fn signature(owner: &str, key: &str, action: Action) -> Option<Inputs> {
    use Action::*;
    use Input::*;
    Some(match (owner, key, action) {
        ("URL", "createObjectURL", Static) => &[Native("Blob")],
        ("URL", "revokeObjectURL", Static) => &[Text],
        ("URL", "constructor", Construct) | ("URL", "parse" | "canParse", Static) => {
            &[Text, Optional(&Text, None)]
        }
        ("URL", "origin" | "searchParams", Get) | ("URL", "toJSON" | "toString", Method) => &[],
        (
            "URL",
            "href" | "protocol" | "username" | "password" | "host" | "hostname" | "port"
            | "pathname" | "search" | "hash",
            Get | Set,
        ) => {
            if action == Set {
                &[Text]
            } else {
                &[]
            }
        }
        ("URLSearchParams", "constructor", Construct) => &[Optional(
            &Union(&[Sequence(&Sequence(&Text)), StringRecord, Text]),
            Some(r#""""#),
        )],
        ("URLSearchParams", "append" | "set", Method) => &[Text, Text],
        ("URLSearchParams", "delete" | "has", Method) => &[Text, Optional(&Text, None)],
        ("URLSearchParams", "get" | "getAll", Method) => &[Text],
        ("URLSearchParams", "size", Get)
        | ("URLSearchParams", "sort" | "toString" | "keys" | "entries" | "values", Method) => &[],
        ("URLSearchParams", "forEach", Method) => &[Callable],
        _ => return None,
    })
}

fn text(arg: &Arg<'_>) -> Option<String> {
    if let Arg::Text(units) = arg {
        Some(String::from_utf16_lossy(units))
    } else {
        None
    }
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
    if action == Action::Static {
        match (key, args) {
            ("createObjectURL", [Arg::Handle(id)]) => {
                let blob = pyv8c_web::primitives::binary::Blob::get(session.objects.get(id)?)?;
                let timeline = session.timelines.get_mut(&realm)?;
                let document = session
                    .dom
                    .loading
                    .origin(realm)
                    .or_else(|| session.messages.worker().map(|w| w.origin.as_str()));
                let url = timeline.object_urls.create(document, blob);
                return Some(Return::Text(url.encode_utf16().collect()));
            }
            ("revokeObjectURL", [value]) => {
                session
                    .timelines
                    .get_mut(&realm)?
                    .object_urls
                    .revoke(&text(value)?);
                return Some(Return::Undefined);
            }
            _ => {}
        }
    }
    match owner {
        "URL" => address(session, key, action, receiver, args),
        "URLSearchParams" => params(session, key, receiver, args),
        _ => None,
    }
}

fn address(
    session: &mut Session,
    key: &str,
    action: Action,
    receiver: u64,
    args: &[Arg<'_>],
) -> Option<Return> {
    if matches!(action, Action::Construct | Action::Static) {
        let input = text(args.first()?)?;
        let base = args.get(1).and_then(text);
        let parsed = Address::parse(&input, base.as_deref());
        return Some(match (key, parsed) {
            ("canParse", url) => Return::Boolean(url.is_ok()),
            ("parse", Ok(url)) => Return::Object(session.insert(url.object())),
            ("parse", Err(_)) => Return::Null,
            ("constructor", Ok(url)) => Return::Bind(url.object()),
            ("constructor", Err(reason)) => Return::TypeError(reason),
            _ => return None,
        });
    }
    let url = session
        .objects
        .project_mut(receiver, Address::from_object)?;
    if key == "searchParams" {
        if let Some(id) = url.params {
            return Some(Return::SameObject(id));
        }
        let params = url.search_params(receiver);
        let id = session.insert(params);
        session
            .objects
            .project_mut(receiver, Address::from_object)?
            .params = Some(id);
        return Some(Return::SameObject(id));
    }
    if action == Action::Set {
        let id = url.params.unwrap_or_default();
        let [url, params] = session.objects.get_disjoint_mut([&receiver, &id]);
        let url = Address::from_object(url?)?;
        let list = params.and_then(Params::from_object);
        return Some(match url.write(key, &text(args.first()?)?, list) {
            Ok(()) => Return::Undefined,
            Err(reason) => Return::TypeError(reason),
        });
    }
    Some(Return::Text(url.read(key)?))
}

// Only after Web IDL conversion of the entire nested sequence does the URL
// algorithm check pair lengths. A later getter/iterator exception wins.
fn init(args: &[Arg<'_>]) -> Option<Return> {
    let params = match args {
        [Arg::Text(raw)] => Params::from_query(&String::from_utf16_lossy(raw)),
        [Arg::Group(n), items @ ..] if *n == items.len() => {
            let mut items = items;
            let mut pairs = Vec::with_capacity(items.len() / 3);
            while !items.is_empty() {
                let [Arg::Group(2), name, value, rest @ ..] = items else {
                    return Some(Return::TypeError("Expected a name-value pair"));
                };
                pairs.push((text(name)?, text(value)?));
                items = rest;
            }
            Params::from_pairs(pairs)
        }
        _ => return None,
    };
    Some(Return::Bind(params.object()))
}

fn params(session: &mut Session, key: &str, receiver: u64, args: &[Arg<'_>]) -> Option<Return> {
    if key == "constructor" {
        return init(args);
    }
    let list = session.objects.project_mut(receiver, Params::from_object)?;
    let name = || text(args.first()?);
    let value = || text(args.get(1)?);
    Some(match key {
        "size" => Return::Number(list.size() as f64),
        "toString" => Return::Text(list.serialize().encode_utf16().collect()),
        "get" => match list.values(&name()?).next() {
            Some(value) => Return::Text(value.encode_utf16().collect()),
            None => Return::Null,
        },
        "getAll" => Return::Strings(list.values(&name()?).cloned().collect()),
        "has" => {
            let filter = value();
            Return::Boolean(
                list.values(&name()?)
                    .any(|v| filter.as_ref().is_none_or(|f| v == f)),
            )
        }
        "append" | "delete" | "set" | "sort" => {
            match key {
                "append" => list.append(name()?, value()?),
                "delete" => list.delete(&name()?, value().as_deref()),
                "set" => list.set(name()?, value()?),
                _ => list.sort(),
            }
            if let Some(owner) = list.owner {
                let [list, url] = session.objects.get_disjoint_mut([&receiver, &owner]);
                if let Some(url) = url.and_then(Address::from_object) {
                    url.update_query(Params::from_object(list?)?);
                }
            }
            Return::Undefined
        }
        "keys" => Return::Iterator(cursor(Mode::Keys)),
        "values" => Return::Iterator(cursor(Mode::Values)),
        "entries" => Return::Iterator(cursor(Mode::Entries)),
        "forEach" => Return::ForEach(cursor(Mode::Entries)),
        _ => return None,
    })
}
