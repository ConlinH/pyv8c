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
            "document" | "navigator" | "screen" | "performance" | "customElements" | "length"
            | "closed" | "frameElement" | "origin" | "isSecureContext" | "location" | "history"
            | "name" | "opener",
            Action::Get,
        ) => Some(&[]),
        ("Window", "blur" | "close" | "focus", Action::Method) => Some(&[]),
        ("Window" | "Document", "location", Action::Set)
        | ("Location", "href", Action::Set)
        | ("Location", "replace" | "assign", Action::Method) => Some(&[Param::UsvString]),
        ("Document" | "ShadowRoot" | "Element", "customElementRegistry", Action::Get) => Some(&[]),
        (
            "HTMLInputElement"
            | "HTMLTextAreaElement"
            | "HTMLSelectElement"
            | "HTMLButtonElement"
            | "HTMLFieldSetElement",
            "validity",
            Action::Get,
        ) => Some(&[]),
        (
            "ValidityState",
            "badInput" | "customError" | "patternMismatch" | "rangeOverflow" | "rangeUnderflow"
            | "stepMismatch" | "tooLong" | "tooShort" | "typeMismatch" | "valid" | "valueMissing",
            Action::Get,
        ) => Some(&[]),
        ("Window", "name", Action::Set) => Some(&[Param::String]),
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
        ("Location", "hash", Action::Set) => Some(&[Param::UsvString]),
        ("History", "length" | "state" | "scrollRestoration", Action::Get) => Some(&[]),
        ("History", "scrollRestoration", Action::Set) => Some(&[Param::Enum("ScrollRestoration")]),
        ("Document", "cookie", Action::Set) => Some(&[Param::String]),
        (
            "Document",
            "defaultView" | "cookie" | "location" | "domain" | "referrer" | "hidden"
            | "visibilityState" | "activeElement",
            Action::Get,
        )
        | ("Document", "hasFocus", Action::Method)
        | ("Element", "classList" | "attributes", Action::Get)
        | ("SVGSVGElement", "viewBox", Action::Get)
        | ("SVGAnimatedRect", "baseVal" | "animVal", Action::Get)
        | (
            "SVGGraphicsElement",
            "nearestViewportElement" | "farthestViewportElement",
            Action::Get,
        )
        | ("HTMLElement" | "SVGElement" | "MathMLElement", "dataset", Action::Get)
        | ("HTMLIFrameElement", "contentWindow" | "contentDocument", Action::Get) => Some(&[]),
        ("Element", "classList", Action::Set) => Some(&[Param::String]),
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
    pub(crate) tree: Tree,
    styles: style::Views,
    canvases: canvas::Contexts,
    pub(crate) loading: loading::Loading,
    graph: Graph,
    mutations: observer::State,
    clocks: std::collections::HashMap<u64, pyv8c_web::timing::TimeOrigin>,
    navigator_realms: std::collections::HashMap<u64, u32>,
    microtask_events: std::collections::HashMap<
        u32,
        std::collections::VecDeque<(u64, &'static std::ffi::CStr, bool)>,
    >,
    output: Vec<u16>,
}
impl Services {
    pub(crate) fn svg_bbox(&mut self, handle: u64) -> Option<pyv8c_web::tree::svg::Rect> {
        let node = *self.graph.nodes.get(&handle)?;
        let viewport = self.viewport(node);
        Some(self.tree.svg_bbox(node, viewport))
    }
    pub(crate) fn svg_ctm(
        &mut self,
        handle: u64,
        screen: bool,
    ) -> Option<pyv8c_web::tree::svg::Transform> {
        let node = *self.graph.nodes.get(&handle)?;
        let viewport = self.viewport(node);
        Some(self.tree.svg_ctm(node, screen, viewport))
    }
    pub(crate) fn scroll_offset(&mut self, handle: u64, vertical: bool) -> Option<f64> {
        let node = *self.graph.nodes.get(&handle)?;
        let viewport = self.viewport(node);
        Some(self.tree.scroll_offset(node, viewport, vertical))
    }
    pub(crate) fn set_scroll_offset(
        &mut self,
        handle: u64,
        vertical: bool,
        value: f64,
    ) -> Option<()> {
        let node = *self.graph.nodes.get(&handle)?;
        let viewport = self.viewport(node);
        self.tree.set_scroll_offset(node, viewport, vertical, value);
        Some(())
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
    pub(crate) fn attribute_names(&self, handle: u64) -> Option<Vec<String>> {
        let node = *self.graph.nodes.get(&handle)?;
        Some(self.tree.attribute_names(node))
    }
    pub(crate) fn has_class_list(&self, handle: u64) -> bool {
        self.graph.class_lists.contains_key(&handle)
    }
    pub(crate) fn clear_links(&mut self) {
        self.graph.links.clear();
    }
    pub(crate) fn node_id(&self, handle: u64) -> Option<pyv8c_web::tree::NodeId> {
        self.graph.nodes.get(&handle).copied()
    }
    pub(crate) fn reset_form(&mut self, node: pyv8c_web::tree::NodeId) {
        self.tree.reset_form(node);
    }
    pub(crate) fn form_data_entries(
        &self,
        form_handle: u64,
        submitter_handle: Option<u64>,
    ) -> Result<Vec<pyv8c_web::http::form_data::FormEntry>, pyv8c_web::tree::FormSubmitError> {
        let Some(&form) = self.graph.nodes.get(&form_handle) else {
            return Err(pyv8c_web::tree::FormSubmitError::NotOwned);
        };
        let submitter = submitter_handle.and_then(|h| self.graph.nodes.get(&h).copied());
        self.tree.form_data_entries(form, submitter)
    }
    pub(crate) fn navigator_realm(&self, handle: u64) -> Option<u32> {
        self.navigator_realms.get(&handle).copied()
    }
    pub(crate) fn is_file_input(&self, node: pyv8c_web::tree::NodeId) -> bool {
        self.tree.is_html_tag(node, "input") && self.tree.input_type(node) == "file"
    }
    pub(crate) fn file_list_gen(&self, node: pyv8c_web::tree::NodeId) -> u64 {
        self.tree.file_list_gen(node)
    }
    pub(crate) fn cached_file_list(&self, node: pyv8c_web::tree::NodeId) -> Option<(u64, u64)> {
        self.graph.input_files.get(&node).copied()
    }
    pub(crate) fn set_file_list(
        &mut self,
        node: pyv8c_web::tree::NodeId,
        handle: u64,
        generation: u64,
        blobs: Vec<pyv8c_web::binary::Blob>,
    ) {
        self.graph.file_lists.insert(handle, blobs);
        self.graph.input_files.insert(node, (handle, generation));
    }
    pub(crate) fn file_list(&self, handle: u64) -> Option<&[pyv8c_web::binary::Blob]> {
        self.graph.file_lists.get(&handle).map(Vec::as_slice)
    }
    pub(crate) fn replace_file_list(
        &mut self,
        node: pyv8c_web::tree::NodeId,
        blobs: Vec<pyv8c_web::binary::Blob>,
    ) {
        if let Some(&(handle, _)) = self.graph.input_files.get(&node)
            && let Some(slot) = self.graph.file_lists.get_mut(&handle)
        {
            *slot = blobs;
        }
    }
    pub(crate) fn document_token(&self, realm: u32) -> Option<u32> {
        self.loading.token(realm)
    }
    pub fn release(&mut self, handle: u64) {
        self.clocks.remove(&handle);
        self.navigator_realms.remove(&handle);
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
    Construct,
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
    pub(crate) links: *const Link,
    pub(crate) link_count: usize,
    pending: bool,
    external_changed: bool,
    reactions: bool,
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
    pub(crate) fn expose_node_handle(&mut self, id: pyv8c_web::tree::NodeId) -> Option<u64> {
        Some(self.expose(id)?.handle)
    }
    pub(crate) fn expose_node_pair(&mut self, id: pyv8c_web::tree::NodeId) -> Option<(u64, u32)> {
        let out = self.expose(id)?;
        Some((out.handle, out.brand))
    }
    pub(crate) fn expose_node_output(&mut self, id: pyv8c_web::tree::NodeId) -> Option<Output> {
        self.expose(id)
    }
    pub(crate) fn queue_data_links(&mut self) {
        let mut dummy = Output::default();
        let _ = self.finish_links(&mut dummy);
    }
    pub(crate) fn export_data_links(&self, out: &mut Output) {
        out.links = self.services.graph.links.as_ptr();
        out.link_count = self.services.graph.links.len();
    }
    pub(crate) fn build_event_path(
        &mut self,
        target: u64,
        composed: bool,
    ) -> Option<(Vec<pyv8c_web::events::PathEntry>, bool)> {
        use pyv8c_web::tree::ShadowMode;
        self.services.graph.links.clear();
        let Some(&start_id) = self.services.graph.nodes.get(&target) else {
            return Some((
                vec![pyv8c_web::events::PathEntry {
                    invocation_target: target,
                    shadow_adjusted_target: target,
                    invocation_target_in_shadow_tree: false,
                    root_of_closed_tree: false,
                    slot_in_closed_tree: false,
                }],
                false,
            ));
        };
        let target_root = self.services.tree.root(start_id);
        let mut raw: Vec<(Option<pyv8c_web::tree::NodeId>, u64, bool, bool, bool)> = Vec::new();
        let mut current = start_id;
        let mut slot_closed = false;
        loop {
            let is_sr = self.services.tree.is_shadow_root(current);
            let cur_root = self.services.tree.root(current);
            let in_shadow = self.services.tree.is_shadow_root(cur_root);
            let handle = self.expose(current)?.handle;
            let root_of_closed =
                is_sr && self.services.tree.shadow_mode(current) == Some(ShadowMode::Closed);
            // Recompute shadow-adjusted target per WHATWG DOM §4.2.5 retarget(a, b).
            let retargeted = self.services.tree.retarget_node(start_id, current);
            raw.push((
                Some(retargeted),
                handle,
                in_shadow,
                root_of_closed,
                slot_closed,
            ));
            slot_closed = false;
            if is_sr {
                if !composed && current == target_root {
                    break;
                }
                let Some(host) = self.services.tree.shadow_host(current) else {
                    break;
                };
                current = host;
                continue;
            }
            if let Some(slot) = self.services.tree.assigned_slot_internal(current) {
                let sr = self.services.tree.root(slot);
                slot_closed = self.services.tree.shadow_mode(sr) == Some(ShadowMode::Closed);
                current = slot;
                continue;
            }
            if let Some(parent) = self.services.tree.parent(current) {
                current = parent;
                continue;
            }
            // Reached a tree root (Document or detached root).
            if self.services.tree[current].kind == 9
                && let Some((window, _)) = self
                    .timelines
                    .values()
                    .filter_map(|t| t.window)
                    .find(|&(_, doc)| doc == handle)
            {
                raw.push((Some(retargeted), window, false, false, false));
            }
            break;
        }
        let mut entries = Vec::with_capacity(raw.len());
        let mut last_adjusted = start_id;
        for (adj_opt, inv_handle, in_shadow, root_closed, slot_is_closed) in raw {
            let adj_handle = if let Some(adj_node) = adj_opt {
                last_adjusted = adj_node;
                self.expose(adj_node)?.handle
            } else {
                inv_handle
            };
            entries.push(pyv8c_web::events::PathEntry {
                invocation_target: inv_handle,
                shadow_adjusted_target: adj_handle,
                invocation_target_in_shadow_tree: in_shadow,
                root_of_closed_tree: root_closed,
                slot_in_closed_tree: slot_is_closed,
            });
        }
        let clear_targets = self
            .services
            .tree
            .is_shadow_root(self.services.tree.root(last_adjusted));
        Some((entries, clear_targets))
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
                            self.performance.register(id, window);
                            id
                        } else if brand == "WorkerNavigator" {
                            let id = self.insert(pyv8c_web::environment::object(brand)?);
                            self.services.navigator_realms.insert(id, window);
                            id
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
            if key == "origin" {
                let origin = self
                    .services
                    .loading
                    .serialized_origin(window)
                    .unwrap_or("null")
                    .to_owned();
                return self.output(Value::Text(origin));
            }
            if key == "isSecureContext" {
                return self.output(Value::Bool(self.services.loading.is_secure_context(window)));
            }
            if key == "name" {
                if action == Action::Set {
                    let value = args.first()?.text()?.to_owned();
                    self.services.loading.set_window_name(window, value);
                    return self.output(Value::Undefined);
                }
                let name = self.services.loading.window_name(window).to_owned();
                return self.output(Value::Text(name));
            }
            if key == "history" {
                let Some((_, doc_handle)) = self.timelines.get(&window).and_then(|t| t.window)
                else {
                    return self.output(Value::Null);
                };
                let doc = *self.services.graph.nodes.get(&doc_handle)?;
                return self.expose_history(doc, doc_handle);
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
                "customElements" => Some("CustomElementRegistry"),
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
                        self.performance.register(id, window);
                        id
                    } else if brand == "CustomElementRegistry" {
                        self.ensure_default_registry(window)
                    } else {
                        let id = self.insert(pyv8c_web::environment::object(brand)?);
                        if brand == "Navigator" {
                            self.services.navigator_realms.insert(id, window);
                        }
                        id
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
        if interface == "Location" {
            let (realm, doc_node) = self.objects.get(&receiver)?.location_target()?;
            if action == Action::Set && key == "hash" {
                if self.services.loading.document_node(realm) == Some(doc_node)
                    && let Some(url) = self.services.location_url(realm)
                {
                    let mut address = pyv8c_web::values::Address::parse(url, None).ok()?;
                    let value = args.first()?.text()?;
                    address.write("hash", value, None).ok()?;
                    let updated = String::from_utf16_lossy(&address.read("href")?);
                    self.services.tree.set_document_url(doc_node, updated)?;
                }
                return self.output(Value::Undefined);
            }
            if action == Action::Set || matches!(key, "replace" | "assign") {
                return self.navigate_location(caller, realm, args.first()?.text()?);
            }
            let Some(url) = self
                .services
                .location_url(realm)
                .filter(|_| self.services.loading.document_node(realm) == Some(doc_node))
                .or_else(|| self.services.tree.document_url(doc_node))
            else {
                return self.output(Value::Text(String::new()));
            };
            if key == "origin" {
                let origin = (self.services.loading.document_node(realm) == Some(doc_node))
                    .then(|| self.services.loading.serialized_origin(realm))
                    .flatten()
                    .map(str::to_owned)
                    .or_else(|| {
                        pyv8c_web::values::Address::parse(url, None)
                            .ok()
                            .and_then(|a| a.read("origin"))
                            .map(|u| String::from_utf16_lossy(&u))
                    })
                    .unwrap_or_else(|| "null".into());
                return self.output(Value::Text(origin));
            }
            let address = pyv8c_web::values::Address::parse(url, None).ok()?;
            return self.output(Value::Text(String::from_utf16_lossy(&address.read(key)?)));
        }
        if interface == "History" {
            let doc = *self.services.graph.histories.get(&receiver)?;
            let value = match (key, action) {
                ("length", Action::Get) => Value::Number(1.0),
                ("state", Action::Get) => Value::Null,
                ("scrollRestoration", Action::Get) => {
                    Value::Text(self.services.loading.scroll_restoration(doc).into())
                }
                ("scrollRestoration", Action::Set) => {
                    match args.first()?.text()? {
                        "auto" => self.services.loading.set_scroll_restoration(doc, "auto"),
                        "manual" => self.services.loading.set_scroll_restoration(doc, "manual"),
                        _ => {}
                    }
                    Value::Undefined
                }
                _ => return None,
            };
            return self.output(value);
        }
        if interface == "DOMTokenList" {
            let node = *self.services.graph.class_lists.get(&receiver)?;
            let value =
                self.services
                    .tree
                    .class_list_invoke(node, key, action == Action::Set, &args)?;
            return self.output(value);
        }
        if key == "classList" {
            let node = *self.services.graph.nodes.get(&receiver)?;
            if action == Action::Set {
                let value = self
                    .services
                    .tree
                    .class_list_invoke(node, "value", true, &args)?;
                return self.output(value);
            }
            return self.expose_class_list(node, receiver);
        }
        if key == "attributes" && interface == "Element" {
            let node = *self.services.graph.nodes.get(&receiver)?;
            return self.expose_named_map(node, receiver);
        }
        if interface == "NamedNodeMap" {
            let elem = *self.services.graph.named_maps.get(&receiver)?;
            let value = match key {
                "length" => Value::Number(self.services.tree.attr_count(elem) as f64),
                "item" => {
                    let Argument::Index(i) = *args.first()? else {
                        return None;
                    };
                    self.services
                        .tree
                        .materialize_attr(elem, i)
                        .map_or(Value::Null, Value::Node)
                }
                "getNamedItem" => self
                    .services
                    .tree
                    .get_attr_node(elem, args.first()?.text()?)
                    .map_or(Value::Null, Value::Node),
                "getNamedItemNS" => {
                    let ns = match args.first()? {
                        Argument::Null => None,
                        Argument::Text(s) => Some(s.as_str()),
                        _ => return None,
                    };
                    self.services
                        .tree
                        .get_attr_node_ns(elem, ns, args.get(1)?.text()?)
                        .map_or(Value::Null, Value::Node)
                }
                "setNamedItem" | "setNamedItemNS" => {
                    let Argument::Node(attr_id) = *args.first()? else {
                        return None;
                    };
                    match self.services.tree.set_attr_node(elem, attr_id) {
                        Ok(old) => old.map_or(Value::Null, Value::Node),
                        Err(e) => Value::Throw(e),
                    }
                }
                "removeNamedItem" => {
                    match self
                        .services
                        .tree
                        .remove_named_item(elem, args.first()?.text()?)
                    {
                        Ok(id) => Value::Node(id),
                        Err(e) => Value::Throw(e),
                    }
                }
                "removeNamedItemNS" => {
                    let ns = match args.first()? {
                        Argument::Null => None,
                        Argument::Text(s) => Some(s.as_str()),
                        _ => return None,
                    };
                    match self
                        .services
                        .tree
                        .remove_named_item_ns(elem, ns, args.get(1)?.text()?)
                    {
                        Ok(id) => Value::Node(id),
                        Err(e) => Value::Throw(e),
                    }
                }
                _ => return None,
            };
            return self.output(value);
        }
        if key == "dataset" {
            let node = *self.services.graph.nodes.get(&receiver)?;
            return self.expose_dataset(node, receiver);
        }
        if key == "validity"
            && matches!(
                interface,
                "HTMLInputElement"
                    | "HTMLTextAreaElement"
                    | "HTMLSelectElement"
                    | "HTMLButtonElement"
                    | "HTMLFieldSetElement"
            )
        {
            let node = *self.services.graph.nodes.get(&receiver)?;
            return self.expose_validity(node, receiver);
        }
        if interface == "ValidityState" {
            let node = *self.services.graph.validity_states.get(&receiver)?;
            let flag = self.services.tree.validity(node).flag(key)?;
            return self.output(Value::Bool(flag));
        }
        if key == "customElementRegistry"
            && matches!(interface, "Document" | "ShadowRoot" | "Element")
        {
            let node = *self.services.graph.nodes.get(&receiver)?;
            let doc = self.services.tree.document(node);
            let Some(owner) = self.services.loading.owner(doc) else {
                return self.output(Value::Null);
            };
            let reg = self.ensure_default_registry(owner);
            let brand = self.class_id("CustomElementRegistry")?;
            return Some(Output {
                kind: Kind::Object,
                brand,
                handle: reg,
                ..Default::default()
            });
        }
        if interface == "Document"
            && matches!(key, "createElement" | "createElementNS")
            && action == Action::Method
        {
            let doc = *self.services.graph.nodes.get(&receiver)?;
            let (ns_html, raw_name) = if key == "createElement" {
                (true, args.first()?.text())
            } else {
                let ns = match args.first() {
                    Some(Argument::Text(s)) => s.as_str(),
                    _ => "",
                };
                (ns == "http://www.w3.org/1999/xhtml", args.get(1)?.text())
            };
            if ns_html
                && let Some(raw_name) = raw_name
                && !raw_name.contains(':')
            {
                let lower = if key == "createElement" {
                    raw_name.to_ascii_lowercase()
                } else {
                    raw_name.to_owned()
                };
                if let Some((reg, entry)) = self.custom_element_lookup_for_doc(doc, &lower) {
                    return Some(Output {
                        kind: Kind::Construct,
                        brand: entry as u32,
                        handle: reg,
                        ..Default::default()
                    });
                }
            }
        }
        if interface == "SVGSVGElement" && key == "viewBox" {
            let node = *self.services.graph.nodes.get(&receiver)?;
            if let Some(&handle) = self.services.graph.svg_view_box_by_node.get(&node)
                && self.objects.contains_key(&handle)
            {
                let brand = self.class_id("SVGAnimatedRect")?;
                return Some(Output {
                    kind: Kind::Object,
                    brand,
                    handle,
                    ..Default::default()
                });
            }
            let handle = self.insert(pyv8c_web::Object::host_object("SVGAnimatedRect"));
            let brand = self.class_id("SVGAnimatedRect")?;
            self.services.graph.svg_view_boxes.insert(handle, node);
            self.services
                .graph
                .svg_view_box_by_node
                .insert(node, handle);
            self.services
                .graph
                .retain(handle, receiver, graph::Edge::SameObject);
            return Some(Output {
                kind: Kind::Object,
                brand,
                handle,
                links: self.services.graph.links.as_ptr(),
                link_count: self.services.graph.links.len(),
                ..Default::default()
            });
        }
        if interface == "SVGAnimatedRect" && matches!(key, "baseVal" | "animVal") {
            let node = *self.services.graph.svg_view_boxes.get(&receiver)?;
            let readonly = key == "animVal";
            let brand = self.class_id("SVGRect")?;
            if let Some(&handle) = self.services.graph.svg_rects.get(&(receiver, readonly))
                && self.objects.contains_key(&handle)
            {
                return Some(Output {
                    kind: Kind::Object,
                    brand,
                    handle,
                    ..Default::default()
                });
            }
            let rect = pyv8c_web::tree::svg::Rect::view_box(node, readonly);
            let handle = self.insert(rect.object());
            self.services
                .graph
                .svg_rects
                .insert((receiver, readonly), handle);
            self.services
                .graph
                .svg_rect_owners
                .insert(handle, (receiver, readonly));
            self.services
                .graph
                .retain(handle, receiver, graph::Edge::SameObject);
            return Some(Output {
                kind: Kind::Object,
                brand,
                handle,
                links: self.services.graph.links.as_ptr(),
                link_count: self.services.graph.links.len(),
                ..Default::default()
            });
        }
        if interface == "SVGGraphicsElement"
            && matches!(key, "nearestViewportElement" | "farthestViewportElement")
        {
            let node = *self.services.graph.nodes.get(&receiver)?;
            let found = self
                .services
                .tree
                .svg_viewport_element(node, key == "farthestViewportElement");
            return self.output(found.map_or(Value::Null, Value::Node));
        }
        if matches!(interface, "Document" | "HTMLDocument")
            && matches!(
                key,
                "domain" | "referrer" | "hidden" | "visibilityState" | "hasFocus"
            )
        {
            let doc = *self.services.graph.nodes.get(&receiver)?;
            let active = self.services.loading.owner(doc).is_some();
            return match key {
                "domain" => self.output(Value::Text(
                    self.services
                        .loading
                        .document_domain(&self.services.tree, doc),
                )),
                "referrer" => {
                    self.output(Value::Text(self.services.loading.document_referrer(doc)))
                }
                "hidden" => self.output(Value::Bool(!active)),
                "visibilityState" => self.output(Value::Text(
                    if active { "visible" } else { "hidden" }.into(),
                )),
                "hasFocus" => self.output(Value::Bool(active)),
                _ => None,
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
                return self.output(if action == Action::Set {
                    Value::Undefined
                } else {
                    Value::Text(String::new())
                });
            };
            let url = svc.loading.origin(owner)?;
            if url == "null" {
                if svc.loading.root(owner) == owner
                    && svc.tree.document_url(document) == Some("about:blank")
                {
                    return self.output(if action == Action::Set {
                        Value::Undefined
                    } else {
                        Value::Text(String::new())
                    });
                }
                return self.output(Value::Throw(DomException::new(
                    "Cookies are unavailable for this origin".into(),
                    "SecurityError".into(),
                )));
            }
            if action == Action::Set {
                let cookie = args.first()?.text()?;
                self.storage.profile.set_cookie(url, cookie)?;
                return self.output(Value::Undefined);
            }
            self.storage.profile.cookies(url, &mut svc.output)?;
            return Some(Output {
                kind: Kind::String,
                ptr: svc.output.as_ptr(),
                len: svc.output.len(),
                ..Default::default()
            });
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
            collection.invoke(&mut service.tree, key, action == Action::Set, &args)?
        } else if let Some(&creator_doc) = service.graph.implementations.get(&receiver)
            && key == "createHTMLDocument"
        {
            let domain = service.loading.document_domain(&service.tree, creator_doc);
            let new_doc = service.tree.create_html_document(args.first()?.text());
            service.tree.set_document_inherited_domain(new_doc, domain);
            Value::Node(new_doc)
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
extern "C" fn bindings_document_meta(
    s: &Session,
    realm: u32,
    sink: Option<unsafe extern "C" fn(*mut std::ffi::c_void, *const u8, usize)>,
    data: *mut std::ffi::c_void,
) -> bool {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Some(sink) = sink else { return false };
        let Some((url, origin)) = s.services.document_meta(realm) else {
            return false;
        };
        let Ok(json) = serde_json::to_string(&serde_json::json!({
            "url": url,
            "origin": origin,
        })) else {
            return false;
        };
        unsafe { sink(data, json.as_ptr(), json.len()) };
        true
    }))
    .unwrap_or(false)
}
#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_selector_matches(
    s: &Session,
    realm: u32,
    selector: *const u8,
    len: usize,
    sink: Option<unsafe extern "C" fn(*mut std::ffi::c_void, *const u8, usize)>,
    data: *mut std::ffi::c_void,
) -> i32 {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Some(sink) = sink else { return -1 };
        if len > isize::MAX as usize || (len != 0 && selector.is_null()) {
            let msg = "Invalid selector buffer";
            unsafe { sink(data, msg.as_ptr(), msg.len()) };
            return -1;
        }
        let bytes = if len == 0 {
            &[][..]
        } else {
            unsafe { std::slice::from_raw_parts(selector, len) }
        };
        let Ok(text) = std::str::from_utf8(bytes) else {
            let msg = "Invalid UTF-8 selector";
            unsafe { sink(data, msg.as_ptr(), msg.len()) };
            return -1;
        };
        match s.services.selector_matches(realm, text) {
            Ok(true) => 1,
            Ok(false) => 0,
            Err(msg) => {
                unsafe { sink(data, msg.as_ptr(), msg.len()) };
                -1
            }
        }
    }))
    .unwrap_or(-1)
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
            if len == 0 {
                if let Some(profile) = profile {
                    s.storage.profile = profile.clone();
                }
                return Ok(());
            }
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
            for (doc_id, node) in s.services.tree.take_blurred() {
                if let Some(realm) = s.services.loading.owner(doc_id)
                    && let Some(&brand) = s.plan.classes.get("FocusEvent")
                {
                    let view = s
                        .timelines
                        .get(&realm)
                        .and_then(|t| t.window)
                        .map(|(w, _)| w)
                        .unwrap_or(0);
                    let ts = s
                        .timelines
                        .get(&realm)
                        .and_then(|t| t.clock.read("now"))
                        .unwrap_or(0.0);
                    for (kind, bubbles) in [("blur", false), ("focusout", true)] {
                        let mut ev = pyv8c_web::events::focus_event(
                            &kind.encode_utf16().collect::<Vec<_>>(),
                            bubbles,
                            false,
                            true,
                            pyv8c_web::events::UiInfo {
                                view,
                                detail: 0,
                                which: 0,
                            },
                            0,
                        );
                        pyv8c_web::events::set_time_stamp(&mut ev, ts);
                        let ev_id = s.insert(ev);
                        s.custom_elements
                            .queue_event_reaction(realm, node, ev_id, brand);
                    }
                }
            }
            out.external_changed = bytes != s.external_bytes();
            out.pending = s.services.collect_resources();
            let check_realm = if window != 0 {
                window
            } else {
                s.services
                    .node_id(receiver)
                    .and_then(|n| s.services.loading.owner(s.services.tree.document(n)))
                    .unwrap_or(0)
            };
            out.reactions = (check_realm != 0 && s.custom_elements.has_reactions(check_realm))
                || s.custom_elements.has_any_reactions();
            Ok(())
        })
        .is_some()
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_microtask_event(
    s: *mut Session,
    realm: u32,
    target_out: *mut u64,
    name_out: *mut *const std::ffi::c_char,
    bubbles_out: *mut bool,
    links_out: *mut Output,
) -> bool {
    let Some(s) = (unsafe { s.as_mut() }) else {
        return false;
    };
    let agent = s.services.loading.root(realm);
    let Some((target, name, bubbles)) = s
        .services
        .microtask_events
        .get_mut(&agent)
        .and_then(std::collections::VecDeque::pop_front)
    else {
        return false;
    };
    s.services.graph.links.clear();
    unsafe {
        *target_out = target;
        *name_out = name.as_ptr();
        *bubbles_out = bubbles;
        if let Some(links) = links_out.as_mut() {
            s.export_links(links);
        }
    }
    true
}
