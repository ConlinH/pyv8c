//! Conversion, receiver checks and publication for DOM-bound calls.
use crate::diagnostics::{Failure, Reporter};
pub(crate) use crate::{
    linker::{Conversion, Parameter},
    runtime::{
        dom::DomState,
        graph::{self, Graph, Link},
        session::Session,
    },
};
pub(crate) use pyv8c_web::{
    Action,
    dom::document::Snapshot,
    dom::tree::Tree,
    primitives::exception::DomException,
    protocol::service::{Argument, Param, ResultValue as Value},
    runtime::environment::Environment,
};
#[repr(u32)]
#[derive(Default)]
pub(crate) enum Kind {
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
    pub(crate) kind: Kind,
    pub(crate) brand: u32,
    pub(crate) handle: u64,
    pub(crate) number: f64,
    pub(crate) ptr: *const u16,
    pub(crate) len: usize,
    pub(crate) links: *const Link,
    pub(crate) link_count: usize,
    pub(crate) pending: bool,
    pub(crate) external_changed: bool,
    pub(crate) reactions: bool,
}
// Length-prefixed UTF-16. Keep lone surrogates intact and avoid JSON or
// pointers into a mutable Storage namespace. Reuse the session scratch space.
pub(crate) fn string_list(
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
pub(crate) struct Input {
    pub(super) tag: u32,
    pub(super) len: u32,
    payload: u64,
    pub(super) ptr: *const u16,
}
const _: () = assert!(
    size_of::<Output>() == 64 && size_of::<Input>() == 24 && std::mem::offset_of!(Input, ptr) == 16
);
pub(crate) mod tag {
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
                if param.required_interface().is_some_and(|name| {
                    !crate::runtime::objects::bindings_is_native(self, input.payload, name)
                }) {
                    return None;
                }
                Argument::Node(*self.dom.graph.nodes.get(&input.payload)?)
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
        self.dom.graph.nodes.contains_key(&handle)
    }
    pub(crate) fn window_document(&self, global: u64) -> Option<u64> {
        self.timelines
            .values()
            .filter_map(|t| t.window)
            .find_map(|(window, doc)| (window == global).then_some(doc))
    }
    pub(crate) fn expose_node_handle(&mut self, id: pyv8c_web::dom::tree::NodeId) -> Option<u64> {
        Some(self.expose(id)?.handle)
    }
    pub(crate) fn expose_node_pair(
        &mut self,
        id: pyv8c_web::dom::tree::NodeId,
    ) -> Option<(u64, u32)> {
        let out = self.expose(id)?;
        Some((out.handle, out.brand))
    }
    pub(crate) fn expose_node_output(
        &mut self,
        id: pyv8c_web::dom::tree::NodeId,
    ) -> Option<Output> {
        self.expose(id)
    }
    pub(crate) fn queue_data_links(&mut self) {
        let mut dummy = Output::default();
        let _ = self.finish_links(&mut dummy);
    }
    pub(crate) fn export_data_links(&self, out: &mut Output) {
        out.links = self.dom.graph.links.as_ptr();
        out.link_count = self.dom.graph.links.len();
    }
    pub(crate) fn export_links(&self, out: &mut Output) {
        out.links = self.dom.graph.links.as_ptr();
        out.link_count = self.dom.graph.links.len();
    }
    pub(crate) fn class_id(&self, name: &str) -> Option<u32> {
        self.plan.classes.get(name).copied()
    }
    pub(crate) fn output(&mut self, value: Value) -> Option<Output> {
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
                self.dom.output.clear();
                self.dom.output.extend(s.encode_utf16());
                out.kind = Kind::String;
                out.ptr = self.dom.output.as_ptr();
                out.len = self.dom.output.len();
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
        self.dom.graph.links.clear();
        let plan = &self.plan;
        let row = plan.slots.get(slot as usize)?;
        if row.kind != crate::linker::SERVICE {
            return None;
        }
        let action = self.plan.calls[slot as usize].action;
        let params = self
            .plan
            .parameters
            .get(row.first as usize..)?
            .get(..row.count as usize)?;
        let args = self.arguments(params, inputs)?;
        let key = row.member;
        let interface = plan.interfaces[row.owner as usize].name;
        let call = crate::api::dom::Invocation {
            interface,
            key,
            action,
            receiver,
            args: &args,
            window,
            caller,
            cache: row.cache,
        };
        self.invoke_dom(slot, call)
    }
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
            crate::api::html::focus::queue_blurred(s);
            out.external_changed = bytes != s.external_bytes();
            out.pending = s.dom.collect_resources();
            out.reactions = s.custom_elements.has_reactions();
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
    let agent = s.dom.loading.root(realm);
    let Some((target, name, bubbles)) = s
        .dom
        .microtask_events
        .get_mut(&agent)
        .and_then(std::collections::VecDeque::pop_front)
    else {
        return false;
    };
    s.dom.graph.links.clear();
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
