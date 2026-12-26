//! Environment snapshots and mounted trees belong to the session, never the plan.
mod canvas;
mod graph;
mod indexed;
pub(crate) mod loading;
pub(crate) mod observer;
mod style;
use super::{
    call::Session,
    environment,
    plan::{Conversion, Parameter},
};
use crate::diagnostics::{Failure, Reporter};
use graph::{Graph, Link};
use pyv8c_web::{
    Action, Object,
    document::Snapshot,
    environment::Environment,
    exception::{self, DomException},
    service::{Argument, Param, ResultValue as Value},
    tree::{self, Tree},
};

// Blink emits the unforgeable location accessor on concrete documents too.
pub(super) fn document_location(owner: &str, key: &str) -> bool {
    key == "location" && matches!(owner, "Document" | "HTMLDocument" | "XMLDocument")
}

pub fn signature(owner: &str, key: &str, action: Action) -> Option<&'static [Param]> {
    let owner = if document_location(owner, key) {
        "Document"
    } else {
        owner
    };
    match (owner, key, action) {
        (
            "Window",
            "document" | "navigator" | "screen" | "performance" | "length" | "closed"
            | "frameElement" | "location" | "opener",
            Action::Get,
        ) => Some(&[]),
        ("Window", "blur" | "close" | "focus", Action::Method) => Some(&[]),
        ("Window" | "Document", "location", Action::Set)
        | ("Location", "href", Action::Set)
        | ("Location", "replace" | "assign", Action::Method) => Some(&[Param::UsvString]),
        ("WorkerGlobalScope", "location" | "navigator" | "performance" | "origin", Action::Get) => {
            Some(&[])
        }
        ("DedicatedWorkerGlobalScope", "name", Action::Get) => Some(&[]),
        (
            "WorkerLocation" | "Location",
            "origin" | "protocol" | "host" | "hostname" | "port" | "pathname" | "search" | "hash"
            | "href",
            Action::Get,
        )
        | ("WorkerLocation" | "Location", "toString", Action::Method) => Some(&[]),
        ("Document", "defaultView" | "cookie" | "location", Action::Get)
        | ("HTMLIFrameElement", "contentWindow" | "contentDocument", Action::Get) => Some(&[]),
        ("Performance", "now", Action::Method) | ("Performance", "timeOrigin", Action::Get) => {
            Some(&[])
        }
        (
            "MutationRecord",
            "type" | "target" | "addedNodes" | "removedNodes" | "previousSibling" | "nextSibling"
            | "attributeName" | "attributeNamespace" | "oldValue",
            Action::Get,
        ) => Some(&[]),
        ("DOMException", _, _) => exception::signature(key, action),
        (_, _, Action::Get) if environment::supports(owner, key) => Some(&[]),
        _ => tree::signature(owner, key, action),
    }
}
#[derive(Default)]
pub(crate) struct Services {
    env: Environment,
    tree: Tree,
    styles: style::Views,
    canvases: canvas::Contexts,
    pub(crate) loading: loading::Loading,
    graph: Graph,
    mutations: observer::State,
    clocks: std::collections::HashMap<u64, pyv8c_web::timing::TimeOrigin>,
    output: Vec<u16>,
}
impl Services {
    pub(crate) fn svg_bbox(&mut self, handle: u64) -> Option<pyv8c_web::tree::svg::Rect> {
        let node = *self.graph.nodes.get(&handle)?;
        let viewport = self.viewport(node);
        Some(self.tree.svg_bbox(node, viewport))
    }
    pub fn new(rules: tree::DomRules) -> Self {
        let mut services = Self {
            tree: Tree::new(rules),
            ..Self::default()
        };
        services.tree.set_media_environment(&services.env);
        services
    }
    pub(crate) fn base_uri(&self, handle: u64) -> Option<String> {
        Some(self.tree.base_uri(*self.graph.nodes.get(&handle)?))
    }
    pub fn release(&mut self, handle: u64) {
        self.clocks.remove(&handle);
        self.styles.release(handle);
        self.canvases.release(handle);
        self.mutations.records.remove(&handle);
        self.mutations.observers.release(handle);
        if let Some(&node) = self.graph.nodes.get(&handle) {
            self.mutations.observers.forget_target(node);
        }
        self.tree
            .set_collecting(self.mutations.observers.collecting());
        self.graph.release(&mut self.tree, handle);
    }
}
#[repr(u32)]
#[derive(Default)]
enum Kind {
    #[default]
    Undefined,
    Null,
    Boolean,
    Number,
    String,
    Object,
    Singleton,
    Strings,
    Throw,
    Bind,
    Window,
    Document,
}
#[repr(C)]
#[derive(Default)]
pub(crate) struct Output {
    kind: Kind,
    brand: u32,
    handle: u64,
    number: f64,
    ptr: *const u16,
    len: usize,
    links: *const Link,
    link_count: usize,
    pending: bool,
    external_changed: bool,
}
// Length-prefixed UTF-16. Keep lone surrogates intact and avoid JSON or
// pointers into a mutable Storage namespace. Reuse the session scratch space.
fn string_list(
    buf: &mut Vec<u16>,
    items: impl ExactSizeIterator<Item = impl Iterator<Item = u16>>,
) -> Option<Output> {
    buf.clear();
    let count = u32::try_from(items.len()).ok()?;
    buf.extend([count as u16, (count >> 16) as u16]);
    for text in items {
        let start = buf.len();
        buf.extend([0, 0]);
        buf.extend(text);
        let len = u32::try_from(buf.len() - start - 2).ok()?;
        buf[start] = len as u16;
        buf[start + 1] = (len >> 16) as u16;
    }
    Some(Output {
        kind: Kind::Strings,
        ptr: buf.as_ptr(),
        len: buf.len(),
        ..Default::default()
    })
}

// Every string points into the C++ call frame. Read only after all V8
// conversions have completed, so reentrant script cannot borrow a mounted tree.
#[repr(C)]
struct Input {
    tag: u32,
    len: u32,
    payload: u64,
    ptr: *const u16,
}
const _: () = assert!(
    size_of::<Output>() == 64 && size_of::<Input>() == 24 && std::mem::offset_of!(Input, ptr) == 16
);
mod tag {
    pub const MISSING: u32 = 0;
    pub const NULL: u32 = 1;
    pub const TEXT: u32 = 2;
    pub const BOOLEAN: u32 = 3;
    pub const NODE: u32 = 4;
    pub const INDEX: u32 = 5;
    pub const BOOLEAN_FIELD: u32 = 6;
    pub const TEXT_FIELD: u32 = 7;
}
impl Session {
    fn arguments(
        &self,
        params: &[Parameter],
        inputs: &[Input],
    ) -> Option<smallvec::SmallVec<[Argument; 2]>> {
        let trailing = params.last().filter(|p| p.variadic());
        let fixed = params.len() - usize::from(trailing.is_some());
        if inputs.len() < fixed || (trailing.is_none() && inputs.len() != fixed) {
            return None;
        }
        inputs
            .iter()
            .enumerate()
            .map(|(i, v)| self.decode(params.get(i).or(trailing)?, v))
            .collect()
    }
    fn decode(&self, param: &Parameter, input: &Input) -> Option<Argument> {
        use Conversion::*;
        Some(match input.tag {
            tag::MISSING if param.optional() => Argument::Missing,
            tag::NULL if param.nullable() => Argument::Null,
            // Legacy string creation options run ToString, but only a dictionary
            // field can request a customized built-in element.
            tag::TEXT if param.kind == Union => Argument::Missing,
            tag::TEXT | tag::TEXT_FIELD
                if matches!(
                    param.kind,
                    Text | NodeOrText | NullToEmpty | Union | ArrayIndexOrText
                ) =>
            {
                Argument::Text(if input.len == 0 {
                    String::new()
                } else {
                    if input.ptr.is_null() {
                        return None;
                    }
                    String::from_utf16_lossy(unsafe {
                        std::slice::from_raw_parts(input.ptr, input.len as usize)
                    })
                })
            }
            tag::BOOLEAN if matches!(param.kind, Boolean | Union) => {
                Argument::Bool(input.payload != 0)
            }
            tag::BOOLEAN_FIELD if param.kind == Dictionary => Argument::Bool(input.payload != 0),
            tag::BOOLEAN_FIELD if param.kind == Union => Argument::BoolField(input.payload != 0),
            tag::NODE if matches!(param.kind, Node | NodeOrText) => {
                if param
                    .required_interface()
                    .is_some_and(|name| !crate::data::bindings_is_native(self, input.payload, name))
                {
                    return None;
                }
                Argument::Node(*self.services.graph.nodes.get(&input.payload)?)
            }
            tag::INDEX if matches!(param.kind, Index | ArrayIndexOrText) => {
                Argument::Index(input.payload.try_into().ok()?)
            }
            _ => return None,
        })
    }
}

// Brand checks precede any later conversions that could execute user JS.
#[unsafe(no_mangle)]
extern "C" fn bindings_is_node(s: &Session, handle: u64) -> bool {
    s.is_node(handle)
}
impl Session {
    pub(crate) fn is_node(&self, handle: u64) -> bool {
        self.services.graph.nodes.contains_key(&handle)
    }
    pub(crate) fn window_document(&self, global: u64) -> Option<u64> {
        self.timelines
            .values()
            .filter_map(|t| t.window)
            .find_map(|(window, doc)| (window == global).then_some(doc))
    }
    pub(crate) fn event_path(&mut self, target: u64) -> Option<Vec<u64>> {
        self.services.graph.links.clear();
        let mut path = vec![target];
        if let Some(&id) = self.services.graph.nodes.get(&target) {
            let mut node = id;
            while let Some(parent) = self.services.tree.parent(node) {
                path.push(self.expose(parent)?.handle);
                node = parent;
            }
            // Only mounted documents have a Window. Detached trees and
            // documents created with createHTMLDocument stop at their root.
            let root = *path.last()?;
            if let Some((window, _)) = self
                .timelines
                .values()
                .filter_map(|t| t.window)
                .find(|&(_, doc)| doc == root)
            {
                path.push(window);
            }
        }
        Some(path)
    }
    pub(crate) fn export_links(&self, out: &mut Output) {
        out.links = self.services.graph.links.as_ptr();
        out.link_count = self.services.graph.links.len();
    }
    fn class_id(&self, name: &str) -> Option<u32> {
        self.plan.classes.get(name).copied()
    }
    fn output(&mut self, value: Value) -> Option<Output> {
        let mut out = Output::default();
        match value {
            Value::Null => out.kind = Kind::Null,
            Value::Bool(v) => {
                out.kind = Kind::Boolean;
                out.number = f64::from(v);
            }
            Value::Number(v) => {
                out.kind = Kind::Number;
                out.number = v;
            }
            Value::Text(s) => {
                self.services.output.clear();
                self.services.output.extend(s.encode_utf16());
                out.kind = Kind::String;
                out.ptr = self.services.output.as_ptr();
                out.len = self.services.output.len();
            }
            Value::Node(id) => return self.expose(id),
            Value::Collection(c) => return self.expose_collection(c),
            Value::Implementation(doc) => return self.implementation(doc),
            Value::Throw(error) => {
                out.kind = Kind::Throw;
                out.brand = self.class_id("DOMException")?;
                out.handle = self.insert(error.into_object());
            }
            Value::Undefined => (),
        }
        Some(out)
    }
    fn serve(
        &mut self,
        slot: u32,
        receiver: u64,
        window: u32,
        caller: u32,
        inputs: &[Input],
    ) -> Option<Output> {
        self.services.graph.links.clear();
        let row = self.plan.slots.get(slot as usize)?;
        if row.kind != super::plan::SERVICE {
            return None;
        }
        let action = self.plan.calls[slot as usize].action;
        let params = self
            .plan
            .parameters
            .get(row.first as usize..)?
            .get(..row.count as usize)?;
        let args = self.arguments(params, inputs)?;
        let key = self.plan.name(row.member);
        let interface = self
            .plan
            .name(self.plan.interfaces[row.owner as usize].name);
        if interface == "DOMException" && action == Action::Construct {
            let exception = DomException::construct(&args)?;
            return Some(Output {
                kind: Kind::Bind,
                brand: row.owner,
                handle: self.insert(exception.into_object()),
                ..Default::default()
            });
        }
        if action == Action::Construct {
            let doc = *self.services.graph.nodes.get(&receiver)?;
            let create = match interface {
                "Text" => "createTextNode",
                "Comment" => "createComment",
                "DocumentFragment" => "createDocumentFragment",
                _ => return None,
            };
            let value = self.services.tree.invoke(doc, create, false, &args)?;
            let mut reply = self.output(value)?;
            reply.kind = Kind::Bind;
            return Some(reply);
        }
        let worker_global = self.messages.worker().is_some()
            && (row.owner == self.plan.global
                || self.plan.classes.get("WorkerGlobalScope") == Some(&row.owner));
        if worker_global {
            let (worker_name, worker_origin) = self
                .messages
                .worker()
                .map(|w| (w.name.clone(), w.origin.clone()))?;
            match (interface, key) {
                ("WorkerGlobalScope", "location" | "navigator" | "performance") => {
                    let brand = match key {
                        "location" => "WorkerLocation",
                        "navigator" => "WorkerNavigator",
                        _ => "Performance",
                    };
                    let index = row.cache;
                    let mut out = Output {
                        kind: Kind::Singleton,
                        number: index as f64,
                        ..Default::default()
                    };
                    if index != 0 && receiver == 0 {
                        out.brand = self.class_id(brand)?;
                        out.handle = if brand == "Performance" {
                            let clock = self.timelines.get(&window)?.clock;
                            let id = self.insert(pyv8c_web::events::target_for("Performance"));
                            self.services.clocks.insert(id, clock);
                            id
                        } else if brand == "WorkerNavigator" {
                            self.insert(pyv8c_web::environment::object(brand)?)
                        } else {
                            self.insert(Object::placeholder(brand, false))
                        };
                    }
                    return Some(out);
                }
                ("WorkerGlobalScope", "origin") => {
                    return self.output(Value::Text(worker_origin));
                }
                ("DedicatedWorkerGlobalScope", "name") => {
                    return self.output(Value::Text(worker_name));
                }
                _ => {}
            }
        }
        if row.owner == self.plan.global && !worker_global {
            if window == 0 {
                return None;
            }
            if matches!(key, "innerWidth" | "innerHeight")
                && self.services.loading.root(window) != window
            {
                let doc = self.timelines.get(&window)?.window?.1;
                let node = *self.services.graph.nodes.get(&doc)?;
                let viewport = self.services.viewport(node).unwrap_or_default();
                let dimension = if key == "innerWidth" {
                    viewport.width
                } else {
                    viewport.height
                };
                return self.output(Value::Number(dimension.into()));
            }
            if matches!(
                key,
                "length" | "closed" | "frameElement" | "opener" | "blur" | "close" | "focus"
            ) {
                return self.output(self.window_property(window, key)?);
            }
            let intrinsic = match key {
                "document" => Some(""),
                "navigator" => Some("Navigator"),
                "screen" => Some("Screen"),
                "performance" => Some("Performance"),
                _ => None,
            };
            if let Some(brand) = intrinsic {
                let index = row.cache;
                let mut out = Output {
                    kind: Kind::Singleton,
                    number: index as f64,
                    ..Default::default()
                };
                if index != 0 && receiver == 0 {
                    out.brand = self.class_id(brand)?;
                    out.handle = if brand == "Performance" {
                        let clock = self.timelines.get(&window)?.clock;
                        let id = self.insert(pyv8c_web::events::target_for("Performance"));
                        self.services.clocks.insert(id, clock);
                        id
                    } else {
                        self.insert(pyv8c_web::environment::object(brand)?)
                    };
                }
                return Some(out);
            }
        } else if !worker_global && !super::call::bindings_receiver(self, slot, receiver, false) {
            return None;
        }
        if (interface == "Window" && key == "location") || document_location(interface, key) {
            let realm = if interface != "Window" {
                let doc = *self.services.graph.nodes.get(&receiver)?;
                self.services.loading.owner(doc).unwrap_or_default()
            } else {
                window
            };
            return if action == Action::Set {
                self.navigate_location(caller, realm, args.first()?.text()?)
            } else {
                self.location(realm)
            };
        }
        if interface == "HTMLCanvasElement" && key == "getContext" {
            return self.canvas_context(receiver, &args);
        }
        if interface == "Document" && key == "cookie" {
            let svc = &mut self.services;
            let document = *svc.graph.nodes.get(&receiver)?;
            // Use the mounted document's effective URL, never a mutable base
            // element or the caller's URL. Blank/srcdoc inherit it from the
            // creator. Offline documents and detached clones have no owner.
            let Some(owner) = svc.loading.owner(document) else {
                return self.output(Value::Text(String::new()));
            };
            let url = svc.loading.origin(owner)?;
            if url == "null" {
                if svc.loading.root(owner) == owner
                    && svc.tree.document_url(document) == Some("about:blank")
                {
                    return self.output(Value::Text(String::new()));
                }
                return self.output(Value::Throw(DomException::new(
                    "Cookies are unavailable for this origin".into(),
                    "SecurityError".into(),
                )));
            }
            self.storage.profile.cookies(url, &mut svc.output)?;
            return Some(Output {
                kind: Kind::String,
                ptr: svc.output.as_ptr(),
                len: svc.output.len(),
                ..Default::default()
            });
        }
        if interface == "Location" {
            let realm = self.objects.get(&receiver)?.location_realm()?;
            if let Some(address) = args.first() {
                return self.navigate_location(caller, realm, address.text()?);
            }
            let Some(url) = self.services.location_url(realm) else {
                return self.output(Value::Text(String::new()));
            };
            let address = pyv8c_web::values::Address::parse(url, None).ok()?;
            return self.output(Value::Text(String::from_utf16_lossy(&address.read(key)?)));
        }
        if interface == "WorkerLocation" {
            let info = self.messages.worker()?;
            if key == "origin" {
                return self.output(Value::Text(info.origin.clone()));
            }
            let url = info.url.as_str();
            let address = pyv8c_web::values::Address::parse(url, None).ok()?;
            return self.output(Value::Text(String::from_utf16_lossy(&address.read(key)?)));
        }
        if matches!(
            (interface, key),
            ("Document", "defaultView")
                | ("HTMLIFrameElement", "contentWindow" | "contentDocument")
        ) {
            return self.frame_property(receiver, key);
        }
        if matches!(self.plan.calls[slot as usize].target, crate::Target::Style) {
            let target = if window != 0 {
                self.timelines.get(&window)?.window?.1
            } else {
                receiver
            };
            return self.serve_style(target, row.member, action, &args);
        }
        if interface == "MutationRecord" {
            return self.record_property(receiver, row.member);
        }
        if interface == "Performance" {
            let number = self.services.clocks.get(&receiver)?.read(key)?;
            return self.output(Value::Number(number));
        }
        if interface == "DOMException" {
            let result = DomException::get(self.objects.get_mut(&receiver)?, key)?;
            return self.output(result);
        }
        if matches!(
            self.plan.calls[slot as usize].target,
            crate::Target::Environment
        ) {
            let value = environment::value(&self.services.env, interface, key)?;
            let result = match value {
                serde_json::Value::String(s) => {
                    let buf = &mut self.services.output;
                    buf.clear();
                    buf.extend(s.encode_utf16());
                    return Some(Output {
                        kind: Kind::String,
                        ptr: buf.as_ptr(),
                        len: buf.len(),
                        ..Default::default()
                    });
                }
                serde_json::Value::Bool(b) => Value::Bool(*b),
                serde_json::Value::Number(n) => Value::Number(n.as_f64()?),
                serde_json::Value::Array(a) => {
                    return string_list(
                        &mut self.services.output,
                        a.iter()
                            .map(|v| v.as_str().expect("validated language tag").encode_utf16()),
                    );
                }
                _ => return None,
            };
            return self.output(result);
        }
        let service = &mut self.services;
        let value = if let Some(collection) = service.graph.collections.get_mut(&receiver) {
            collection.invoke(&service.tree, key, &args)?
        } else if service.graph.implementations.contains_key(&receiver)
            && key == "createHTMLDocument"
        {
            Value::Node(service.tree.create_html_document(args.first()?.text()))
        } else {
            let id = *service.graph.nodes.get(&receiver)?;
            service.tree.invoke(id, key, action == Action::Set, &args)?
        };
        self.output(value)
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_mount(
    s: &mut Session,
    realm: u32,
    global: u64,
    bytes: *const u8,
    len: usize,
    out: &mut Output,
) -> bool {
    Reporter::for_session(s)
        .run("mount", || {
            if global == 0 {
                return Err(Failure::Input("missing global handle"));
            }
            if !s.timelines.contains_key(&realm) {
                return Err(Failure::Stale("mount Realm"));
            }
            let snapshot = if len == 0 {
                None
            } else {
                if bytes.is_null() || len > isize::MAX as usize {
                    return Err(Failure::Input("snapshot buffer"));
                }
                let doc: Snapshot =
                    serde_json::from_slice(unsafe { std::slice::from_raw_parts(bytes, len) })
                        .map_err(|_| Failure::Input("snapshot JSON"))?;
                if !doc.is_valid() {
                    return Err(Failure::Input("snapshot structure"));
                }
                Some(doc)
            };
            let child = snapshot.is_none();
            s.services.graph.links.clear();
            let id = s
                .services
                .mount(realm, snapshot)
                .ok_or(Failure::Contract("document mount"))?;
            crate::diagnostics::runtime_log!(Reporter::for_session(s), 1, "document.mounted", {"realm":realm,"document":format!("{id:?}"),"iframe":child});
            *out = s.expose(id).ok_or(Failure::Contract("document wrapper"))?;
            s.timelines
                .get_mut(&realm)
                .ok_or(Failure::Stale("mount Realm"))?
                .window = Some((global, out.handle));
            s.finish_links(out)
                .ok_or(Failure::Contract("document links"))?;
            Ok(())
        })
        .is_some()
}
#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_environment(
    s: &mut Session,
    bytes: *const u8,
    len: usize,
    profile: Option<&crate::storage::Profile>,
) -> bool {
    Reporter::for_session(s)
        .run("environment", || {
            if bytes.is_null() || len > isize::MAX as usize {
                return Err(Failure::Input("environment buffer"));
            }
            s.services.env =
                serde_json::from_slice(unsafe { std::slice::from_raw_parts(bytes, len) })
                    .map_err(|_| Failure::Input("environment JSON"))?;
            s.services.tree.set_media_environment(&s.services.env);
            if let Some(profile) = profile {
                s.storage.profile = profile.clone();
            }
            Ok(())
        })
        .is_some()
}
#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_service(
    s: &mut Session,
    slot: u32,
    receiver: u64,
    window: u32,
    caller: u32,
    args: *const Input,
    len: usize,
    out: &mut Output,
) -> bool {
    Reporter::for_session(s)
        .run("service", || {
            if len > i32::MAX as usize || (len != 0 && args.is_null()) {
                return Err(Failure::Input("service argument buffer"));
            }
            if s.plan.calls.get(slot as usize).is_none() {
                return Err(Failure::Input("unknown slot"));
            }
            // Retired Window references can still answer fields such as closed.
            // The owning domain validates liveness for the requested operation.
            let inputs = if len == 0 {
                &[][..]
            } else {
                unsafe { std::slice::from_raw_parts(args, len) }
            };
            if matches!(
                s.plan.calls.get(slot as usize).map(|call| call.target),
                Some(crate::Target::Environment)
            ) {
                // Immutable scalar/array snapshots cannot expose nodes or schedule work.
                *out = s
                    .serve(slot, receiver, window, caller, inputs)
                    .ok_or(Failure::Contract("environment result"))?;
                return Ok(());
            }
            let bytes = s.external_bytes();
            *out = s
                .serve(slot, receiver, window, caller, inputs)
                .ok_or(Failure::Contract("service result"))?;
            s.finish_links(out)
                .ok_or(Failure::Contract("service object links"))?;
            out.external_changed = bytes != s.external_bytes();
            out.pending = s.services.collect_resources();
            Ok(())
        })
        .is_some()
}
