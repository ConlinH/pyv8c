//! Conversion is fixed by the linked signature. Each call receives a borrowed
//! snapshot only after all JS getters have finished. No JS or V8 handles here.
mod binary;
mod canvas;
pub(crate) mod crypto;
mod encoding;
pub(crate) mod form_data;
pub(crate) mod geometry;
mod http;
pub(crate) mod network;
pub(crate) mod performance;
pub(crate) mod result;
mod shadow;
mod svg;
mod transfer;
mod url;
pub(crate) mod xhr;

use crate::call::Session;
use crate::reply;
use pyv8c_web::{Action, Object, binary::Blob, exception::DomException};
use result::DataReply;
pub(crate) use result::Return;
use std::{ffi::c_void, slice};

#[derive(Clone, Copy)]
pub(crate) enum TypedArrayKind {
    Uint8Clamped,
    Float32,
    Float64,
}

impl TypedArrayKind {
    pub(crate) fn idl_name(self) -> &'static str {
        match self {
            Self::Uint8Clamped => "Uint8ClampedArray",
            Self::Float32 => "Float32Array",
            Self::Float64 => "Float64Array",
        }
    }
    pub(crate) fn input_tag(self) -> u32 {
        match self {
            Self::Uint8Clamped => 2,
            Self::Float32 => 3,
            Self::Float64 => 4,
        }
    }
}

// Trusted signatures describe domain inputs, not V8 argument positions.
// A ZIP can expose a member but cannot select arbitrary adapters or defaults.
#[derive(Clone, Copy)]
pub(crate) enum Input {
    Text,
    ByteString,
    ByteRecord,
    Short,
    Double,
    Float,
    UnrestrictedDouble,
    EnforceRangeLong,
    Unsigned,
    Json,
    Nullable(&'static Input),
    AsAny(&'static Input),
    SubsetDictionary(&'static str, &'static [(&'static str, Input)]),
    RequiredSubsetDictionary(&'static str, &'static [(&'static str, Input)]),
    Boolean,
    Integer,
    ClampedInteger,
    Overload(&'static Input),
    Overloads(&'static [Inputs]),
    FormValue,
    Optional(&'static Input, Option<&'static str>),
    Dictionary(&'static str, &'static [(&'static str, Input)]),
    Enum(&'static str, &'static [&'static str]),
    Sequence(&'static Input),
    Variadic(&'static Input),
    StringRecord,
    Union(&'static [Input]),
    Native(&'static str),
    NativeWithView(&'static str),
    Buffer,
    View,
    MutableView,
    TypedView(TypedArrayKind, bool),
    Span,
    WriteBack(&'static str, [&'static str; 2]),
    Callable,
    Serialize,
    Publish(Inputs),
    Object,
    ObjectFields(&'static [(&'static str, Input)]),
    AnyNull,
    ObservableArray(&'static Input),
}

pub(crate) type Inputs = &'static [Input];
// Select the executor together with the trusted signature. Different domains
// can expose operations on the same global (e.g. Base64 and page requests).
#[derive(Copy, Clone)]
pub(crate) enum Domain {
    Canvas,
    Svg,
    Storage,
    Url,
    Binary,
    Clone,
    Publish,
    Worker,
    Messaging,
    Xhr,
    Http,
    Encoding,
    Dom,
    Performance,
    Crypto,
    FormData,
    Geometry,
    Shadow,
}

fn dom_signature(owner: &str, key: &str, action: Action) -> Option<Inputs> {
    use Action::*;
    use Input::*;
    Some(match (owner, key, action) {
        ("Element", "getAttributeNames", Method) => &[],
        ("Element", "scrollTop" | "scrollLeft", Get) => &[],
        ("Element", "scrollTop" | "scrollLeft", Set) => &[UnrestrictedDouble],
        ("CSS", "escape", Static) => &[Text],
        ("CSS", "supports", Static) => &[Text, Overload(&Text)],
        ("DOMTokenList", "supports", Method) => &[Text],
        ("HTMLScriptElement", "supports", Static) => &[Text],
        ("HTMLInputElement", "files", Get) | ("FileList", "length", Get) => &[],
        ("HTMLInputElement", "files", Set) => &[Nullable(&Native("FileList"))],
        ("FileList", "item", Method) => &[Unsigned],
        _ => return None,
    })
}

fn dom_execute(
    session: &mut Session,
    owner: &str,
    key: &str,
    action: Action,
    receiver: u64,
    args: &[Arg<'_>],
) -> Option<Return> {
    match (owner, key, action) {
        ("Element", "getAttributeNames", Action::Method) => {
            Some(Return::Strings(session.services.attribute_names(receiver)?))
        }
        ("Element", "scrollTop" | "scrollLeft", Action::Get) => Some(Return::Number(
            session
                .services
                .scroll_offset(receiver, key == "scrollTop")?,
        )),
        ("Element", "scrollTop" | "scrollLeft", Action::Set) => {
            let [Arg::Number(value)] = args else {
                return None;
            };
            session
                .services
                .set_scroll_offset(receiver, key == "scrollTop", *value)?;
            Some(Return::Undefined)
        }
        ("CSS", "escape", Action::Static) => {
            let [Arg::Text(value)] = args else {
                return None;
            };
            let escaped = pyv8c_web::tree::style::escape(&String::from_utf16_lossy(value));
            Some(Return::Text(escaped.encode_utf16().collect()))
        }
        ("CSS", "supports", Action::Static) => match args {
            [Arg::Text(prop), Arg::Missing] => {
                let text = String::from_utf16_lossy(prop);
                Some(Return::Boolean(pyv8c_web::tree::style::supports_condition(
                    &text,
                )))
            }
            [Arg::Text(prop), Arg::Text(val)] => {
                let prop = String::from_utf16_lossy(prop);
                let val = String::from_utf16_lossy(val);
                Some(Return::Boolean(pyv8c_web::tree::style::supports_pair(
                    &prop, &val,
                )))
            }
            _ => None,
        },
        ("DOMTokenList", "supports", Action::Method) => {
            if !session.services.has_class_list(receiver) {
                return None;
            }
            Some(Return::TypeError("DOMTokenList has no supported tokens."))
        }
        ("HTMLScriptElement", "supports", Action::Static) => {
            let [Arg::Text(value)] = args else {
                return None;
            };
            Some(Return::Boolean(
                value.iter().copied().eq("classic".encode_utf16()),
            ))
        }
        ("HTMLInputElement", "files", Action::Get) => {
            let node = session.services.node_id(receiver)?;
            if !session.services.is_file_input(node) {
                return Some(Return::Null);
            }
            let generation = session.services.file_list_gen(node);
            if let Some((handle, saved_gen)) = session.services.cached_file_list(node)
                && saved_gen == generation
                && session.objects.contains_key(&handle)
            {
                return Some(Return::SameObject(handle));
            }
            let handle = session.insert(Object::host_object("FileList"));
            session
                .services
                .set_file_list(node, handle, generation, Vec::new());
            Some(Return::SameObject(handle))
        }
        ("HTMLInputElement", "files", Action::Set) => {
            let node = session.services.node_id(receiver)?;
            let [Arg::Handle(id)] = args else {
                return None;
            };
            if session.services.is_file_input(node) {
                if *id == 0 {
                    session.services.replace_file_list(node, Vec::new());
                } else if let Some(blobs) = session.services.file_list(*id) {
                    let cloned = blobs.to_vec();
                    session.services.replace_file_list(node, cloned);
                }
            }
            Some(Return::Undefined)
        }
        ("FileList", "length", Action::Get) => Some(Return::Number(
            session.services.file_list(receiver)?.len() as f64,
        )),
        ("FileList", "item", Action::Method) => {
            let [Arg::Number(n)] = args else {
                return None;
            };
            let idx = n.trunc().rem_euclid(4_294_967_296.0) as usize;
            let Some(blob) = session.services.file_list(receiver)?.get(idx).cloned() else {
                return Some(Return::Null);
            };
            Some(Return::Object(session.insert(blob.into_object())))
        }
        _ => None,
    }
}

pub(crate) fn link(owner: &str, key: &str, action: Action) -> Option<(Domain, Inputs)> {
    use Input::*;
    if action == Action::Method
        && let Some(signature) = transfer::signature(owner, key)
    {
        return Some(signature);
    }
    if owner == "Worker" && action == Action::Construct {
        return Some((
            Domain::Worker,
            &[
                Union(&[Text, Native("TrustedScriptURL")]),
                Dictionary(
                    "WorkerOptions",
                    &[
                        (
                            "credentials",
                            Optional(
                                &Enum("RequestCredentials", &["omit", "same-origin", "include"]),
                                Some(r#""same-origin""#),
                            ),
                        ),
                        ("name", Optional(&Text, Some(r#""""#))),
                        (
                            "type",
                            Optional(
                                &Enum("WorkerType", &["classic", "module"]),
                                Some(r#""classic""#),
                            ),
                        ),
                    ],
                ),
            ],
        ));
    }
    if owner == "WorkerGlobalScope" && key == "importScripts" && action == Action::Method {
        return Some((
            Domain::Worker,
            &[Variadic(&Union(&[Text, Native("TrustedScriptURL")]))],
        ));
    }
    if owner == "BroadcastChannel" {
        match (key, action) {
            ("constructor", Action::Construct) => return Some((Domain::Messaging, &[Text])),
            ("name", Action::Get) | ("close", Action::Method) => {
                return Some((Domain::Messaging, &[]));
            }
            _ => {}
        }
    }
    if matches!(
        owner,
        "MessageChannel"
            | "MessagePort"
            | "Worker"
            | "DedicatedWorkerGlobalScope"
            | "WorkerGlobalScope"
    ) && matches!(
        (owner, key, action),
        ("MessageChannel", "constructor", Action::Construct)
            | ("MessageChannel", "port1" | "port2", Action::Get)
            | ("MessagePort", "start" | "close", Action::Method)
            | ("Worker", "terminate", Action::Method)
            | (
                "DedicatedWorkerGlobalScope" | "WorkerGlobalScope",
                "close",
                Action::Method
            )
    ) {
        return Some((Domain::Messaging, &[]));
    }
    url::signature(owner, key, action)
        .map(|p| (Domain::Url, p))
        .or_else(|| canvas::signature(owner, key, action).map(|p| (Domain::Canvas, p)))
        .or_else(|| geometry::signature(owner, key, action).map(|p| (Domain::Geometry, p)))
        .or_else(|| svg::signature(owner, key, action).map(|p| (Domain::Svg, p)))
        .or_else(|| crate::storage::signature(owner, key, action).map(|p| (Domain::Storage, p)))
        .or_else(|| binary::signature(owner, key, action).map(|p| (Domain::Binary, p)))
        .or_else(|| http::signature(owner, key, action).map(|p| (Domain::Http, p)))
        .or_else(|| encoding::signature(owner, key, action).map(|p| (Domain::Encoding, p)))
        .or_else(|| dom_signature(owner, key, action).map(|p| (Domain::Dom, p)))
        .or_else(|| performance::signature(owner, key, action).map(|p| (Domain::Performance, p)))
        .or_else(|| crypto::signature(owner, key, action).map(|p| (Domain::Crypto, p)))
        .or_else(|| form_data::signature(owner, key, action).map(|p| (Domain::FormData, p)))
        .or_else(|| shadow::signature(owner, key, action).map(|p| (Domain::Shadow, p)))
        .or_else(|| {
            (owner == "XMLHttpRequest")
                .then(|| xhr::signature(key, action))
                .flatten()
                .map(|p| (Domain::Xhr, p))
        })
}

pub(crate) enum Arg<'a> {
    Missing,
    ExplicitUndefined,
    Text(&'a [u16]),
    Bytes(&'a [u8]),
    Handle(u64),
    Number(f64),
    Boolean(bool),
    Group(usize),
    Enum(u64),
    Serialized(&'a [u8]),
}
#[repr(C)]
struct DataArg {
    tag: u32,
    size: u32,
    payload: u64,
    data: *const c_void,
}
#[derive(Default, Clone, Copy)]
#[repr(C)]
pub(crate) struct DataObject {
    pub(crate) handle: u64,
    pub(crate) brand: u32,
}
const _: () = assert!(size_of::<DataArg>() == 24 && size_of::<DataObject>() == 16);

impl DataArg {
    unsafe fn read(&self) -> Option<Arg<'_>> {
        let n = self.size as usize;
        if n != 0 && self.data.is_null() {
            return None;
        }
        Some(match self.tag {
            0 => {
                if self.payload == 0 {
                    Arg::Missing
                } else {
                    Arg::ExplicitUndefined
                }
            }
            1 => Arg::Text(if n == 0 {
                &[]
            } else {
                unsafe { slice::from_raw_parts(self.data.cast(), n) }
            }),
            2 => Arg::Bytes(if n == 0 {
                &[]
            } else {
                unsafe { slice::from_raw_parts(self.data.cast(), n) }
            }),
            3 => Arg::Handle(self.payload),
            4 => Arg::Number(f64::from_bits(self.payload)),
            5 => Arg::Boolean(self.payload != 0),
            6 => Arg::Group(self.payload.try_into().ok()?),
            7 => Arg::Enum(self.payload),
            8 => Arg::Serialized(if n == 0 {
                &[]
            } else {
                unsafe { slice::from_raw_parts(self.data.cast(), n) }
            }),
            _ => return None,
        })
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_data(
    session: *mut Session,
    slot: u32,
    realm: u32,
    receiver: u64,
    args: *const DataArg,
    count: usize,
    out: *mut DataReply,
) -> bool {
    reply(out, || {
        let session = unsafe { session.as_mut() }?;
        let plan = session.plan.clone();
        let index = slot as usize;
        let row = plan.slots.get(index)?;
        if row.kind != crate::plan::DATA
            || count > u32::MAX as usize
            || (count != 0 && args.is_null())
        {
            return None;
        }
        let owner = plan.name(plan.interfaces.get(row.owner as usize)?.name);
        let key = plan.name(row.member);
        let action = plan.calls[index].action;
        let raw = if count == 0 {
            &[]
        } else {
            unsafe { slice::from_raw_parts(args, count) }
        };
        let args = raw
            .iter()
            .map(|v| unsafe { v.read() })
            .collect::<Option<smallvec::SmallVec<[_; 2]>>>()?;
        let crate::Target::Data(domain) = plan.calls[index].target else {
            return None;
        };
        let result = match domain {
            Domain::Clone | Domain::Publish => return None, // handled by the graph adapter
            Domain::Canvas => canvas::execute(session, owner, key, action, receiver, &args),
            Domain::Geometry => geometry::execute(session, owner, key, action, receiver, &args),
            Domain::Svg => svg::execute(session, owner, key, action, receiver, &args),
            Domain::Storage => crate::storage::execute(session, owner, key, realm, receiver, &args),
            Domain::Worker => {
                if owner == "WorkerGlobalScope" && key == "importScripts" {
                    crate::messaging::import_scripts(session, realm, &args)
                } else {
                    crate::messaging::create(session, realm, &args)
                }
            }
            Domain::Messaging => {
                crate::messaging::operation(session, owner, key, action, receiver, realm, &args)
            }
            Domain::Url => url::execute(session, owner, key, action, receiver, realm, &args),
            Domain::Binary => binary::execute(session, owner, key, action, receiver, &args),
            Domain::Xhr => xhr::execute(session, key, action, receiver, realm, &args),
            Domain::Http => http::execute(session, owner, key, action, receiver, realm, &args),
            Domain::Encoding => encoding::execute(session, owner, key, action, receiver, &args),
            Domain::Dom => dom_execute(session, owner, key, action, receiver, &args),
            Domain::Performance => {
                performance::execute(session, owner, key, action, receiver, realm, &args)
            }
            Domain::Crypto => crypto::execute(session, owner, key, action, receiver, realm, &args),
            Domain::FormData => form_data::execute(session, key, action, receiver, &args),
            Domain::Shadow => shadow::execute(session, owner, key, action, receiver, realm, &args),
        }?;
        result.lower(session, realm)
    })
}

pub(crate) fn publish(session: &mut Session, value: Object) -> Option<DataObject> {
    let brand = *session.plan.classes.get(value.interface())?;
    Some(DataObject {
        handle: session.insert(value),
        brand,
    })
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn bindings_is_native(
    session: &Session,
    handle: u64,
    interface_name: u32,
) -> bool {
    let Some((object, name)) = session
        .objects
        .get(&handle)
        .zip(session.plan.try_name(interface_name))
    else {
        return false;
    };
    // Node subtypes can be several IDL ancestors away from the required
    // interface. Use the same immutable brand chain as receiver validation.
    let plan = &session.plan;
    object.supports(name)
        || (name == "Window"
            && session
                .timelines
                .values()
                .any(|t| t.window.is_some_and(|(w, _)| w == handle)))
        || (session.is_node(handle)
            && plan
                .classes
                .get(object.interface())
                .zip(plan.classes.get(name))
                .is_some_and(|(&brand, &base)| plan.inherits(brand, base)))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_clone_object(
    session: *mut Session,
    source: u64,
    out: *mut DataObject,
) -> bool {
    reply(out, || {
        let session = unsafe { session.as_mut() }?;
        let object = if session.objects.get(&source)?.interface() == "DOMQuad" {
            let pts = geometry::live_quad_points(session, source)?;
            pyv8c_web::quad::Quad::new(pts).object()
        } else {
            session.objects.get(&source)?.structured_clone()?
        };
        publish(session, object)
    })
}
