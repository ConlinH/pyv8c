use crate::bridge::arguments::result::Read;
use crate::bridge::arguments::{Action, Arg, Input, Inputs, Return, Session};
use pyv8c_web::primitives::binary::{Blob, BlobBuilder, File};

pub(crate) fn signature(owner: &str, key: &str, action: Action) -> Option<Inputs> {
    use Input::*;
    const BITS: Input = Sequence(&Union(&[Buffer, View, Native("Blob"), Text]));
    const ENDINGS: (&str, Input) = (
        "endings",
        Optional(
            &Enum("EndingType", &["transparent", "native"]),
            Some(r#""transparent""#),
        ),
    );
    const CONTENT: (&str, Input) = ("type", Optional(&Text, Some(r#""""#)));
    Some(match (owner, key, action) {
        ("Blob", "constructor", Action::Construct) => &[
            Optional(&BITS, None),
            Dictionary("BlobPropertyBag", &[ENDINGS, CONTENT]),
        ],
        ("File", "constructor", Action::Construct) => &[
            BITS,
            Text,
            Dictionary(
                "FilePropertyBag",
                &[ENDINGS, CONTENT, ("lastModified", Optional(&Integer, None))],
            ),
        ],
        ("Blob", "slice", Action::Method) => &[
            Optional(&ClampedInteger, Some("0")),
            Optional(&ClampedInteger, Some("0x7FFFFFFFFFFFFFFF")),
            CONTENT.1,
        ],
        ("Blob", "size" | "type", Action::Get)
        | ("Blob", "text" | "arrayBuffer" | "bytes", Action::Method)
        | (
            "File",
            "name" | "lastModified" | "lastModifiedDate" | "webkitRelativePath",
            Action::Get,
        ) => &[],
        _ => return None,
    })
}

fn optional_number(arg: &Arg<'_>) -> Option<Option<f64>> {
    match arg {
        Arg::Number(n) => Some(Some(*n)),
        Arg::Missing => Some(None),
        _ => None,
    }
}

fn construct(session: &Session, owner: &str, args: &[Arg<'_>]) -> Option<Return> {
    let [Arg::Group(n), rest @ ..] = args else {
        return None;
    };
    let (parts, options) = rest.split_at_checked(*n)?;
    let (file, options) = match (owner, options) {
        ("File", [Arg::Text(name), opts @ .., modified]) => {
            (Some(File::new(name, optional_number(modified)?)), opts)
        }
        ("Blob", opts) => (None, opts),
        _ => return None,
    };
    let [Arg::Enum(ending), Arg::Text(mime)] = options else {
        return None;
    };
    let mut builder = BlobBuilder::new(*ending == 1);
    for part in parts {
        match part {
            Arg::Text(text) => builder.push_text(text),
            Arg::Bytes(bytes) => builder.push_bytes(bytes),
            Arg::Handle(id) => builder.push_bytes(Blob::get(session.objects.get(id)?)?.bytes()),
            _ => return None,
        }
    }
    Some(Return::Bind(builder.finish(mime, file).into_object()))
}

pub(crate) fn execute(
    session: &mut Session,
    owner: &str,
    key: &str,
    action: Action,
    receiver: u64,
    args: &[Arg<'_>],
) -> Option<Return> {
    if action == Action::Construct {
        return construct(session, owner, args);
    }
    let blob = Blob::get(session.objects.get(&receiver)?)?;
    Some(match (key, args) {
        ("size", []) => Return::Number(blob.bytes().len() as f64),
        ("type", []) => Return::Text(blob.mime().encode_utf16().collect()),
        ("name", []) => Return::Text(blob.file()?.name.encode_utf16().collect()),
        ("lastModified", []) => Return::Number(blob.file()?.last_modified as f64),
        ("lastModifiedDate", []) => Return::Date(blob.file()?.last_modified as f64),
        ("webkitRelativePath", []) if blob.file().is_some() => Return::Text(Vec::new()),
        ("slice", [start, end, Arg::Text(mime)]) => {
            let slice = blob.slice(
                optional_number(start)?.unwrap_or(0.0),
                optional_number(end)?.unwrap_or(f64::INFINITY),
                mime,
            );
            Return::Object(session.insert(slice.into_object()))
        }
        ("text", []) => Return::Deferred(Read::Text(blob.clone())),
        ("arrayBuffer", []) => Return::Deferred(Read::Buffer(blob.clone())),
        ("bytes", []) => Return::Deferred(Read::Bytes(blob.clone())),
        _ => return None,
    })
}
