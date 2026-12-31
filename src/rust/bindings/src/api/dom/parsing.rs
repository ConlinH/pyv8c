//! Bindings for `DOMParser` and `XMLSerializer`.
use crate::bridge::arguments::{Action, Arg, Input, Inputs, Return, Session};

const SUPPORTED_TYPES: &[&str] = &[
    "text/html",
    "text/xml",
    "application/xml",
    "application/xhtml+xml",
    "image/svg+xml",
];

pub(crate) fn signature(owner: &str, key: &str, action: Action) -> Option<Inputs> {
    use Action::*;
    use Input::*;
    Some(match (owner, key, action) {
        ("DOMParser" | "XMLSerializer", "constructor", Construct) => &[],
        ("DOMParser", "parseFromString", Method) => &[
            Union(&[Text, Native("TrustedHTML")]),
            Enum("SupportedType", SUPPORTED_TYPES),
        ],
        ("XMLSerializer", "serializeToString", Method) => &[Native("Node")],
        _ => return None,
    })
}

pub(crate) fn execute(
    session: &mut Session,
    owner: &str,
    key: &str,
    action: Action,
    _receiver: u64,
    realm: u32,
    args: &[Arg<'_>],
) -> Option<Return> {
    match (owner, key, action) {
        ("DOMParser", "constructor", Action::Construct) => Some(Return::Bind(
            pyv8c_web::object::Object::host_object_with_base("DOMParser", "DOMParser", ()),
        )),
        ("XMLSerializer", "constructor", Action::Construct) => Some(Return::Bind(
            pyv8c_web::object::Object::host_object_with_base("XMLSerializer", "XMLSerializer", ()),
        )),
        ("DOMParser", "parseFromString", Action::Method) => {
            let source = match args.first()? {
                Arg::Text(t) => String::from_utf16_lossy(t),
                _ => return None,
            };
            let Arg::Enum(mime_idx) = *args.get(1)? else {
                return None;
            };
            let mime = *SUPPORTED_TYPES.get(mime_idx as usize)?;
            let url = session
                .timelines
                .get(&realm)
                .and_then(|t| t.window)
                .and_then(|(_, doc_h)| session.dom.node_id(doc_h))
                .and_then(|doc_id| session.dom.tree.document_url(doc_id))
                .unwrap_or("about:blank")
                .to_owned();
            session.dom.clear_links();
            let new_doc = session.dom.tree.parse_from_string(url, &source, mime);
            let handle = session.expose_node_handle(new_doc)?;
            session.queue_data_links();
            Some(Return::Object(handle))
        }
        ("XMLSerializer", "serializeToString", Action::Method) => {
            let Arg::Handle(node_handle) = *args.first()? else {
                return None;
            };
            let node = session.dom.node_id(node_handle)?;
            let serialized = session.dom.tree.serialize_to_xml(node);
            Some(Return::Text(serialized.encode_utf16().collect()))
        }
        _ => None,
    }
}
