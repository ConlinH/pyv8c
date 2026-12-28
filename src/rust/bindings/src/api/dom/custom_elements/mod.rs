//! Owner-local custom element registries and reaction queues.
//! No V8 handles or JS objects live here: constructors and callbacks remain
//! in private V8 Maps on each registry wrapper.
use crate::runtime::objects::Cleanup;
mod reactions;
use crate::{
    api::events::{Kind as EffectKind, Output as EffectOutput},
    bridge::service::Output as ServiceOutput,
    runtime::session::Session,
};
use pyv8c_web::{
    Object,
    dom::tree::{CeReaction, CustomElementState, NodeId, is_valid_custom_element_name},
    primitives::exception::DomException,
};
use std::{
    collections::{HashMap, VecDeque},
    ffi::c_char,
    slice,
};

const PROTO_PROPS: [*const c_char; 5] = [
    c"connectedCallback".as_ptr(),
    c"disconnectedCallback".as_ptr(),
    c"connectedMoveCallback".as_ptr(),
    c"adoptedCallback".as_ptr(),
    c"attributeChangedCallback".as_ptr(),
];

#[repr(C)]
struct ConstructorProperty {
    name: *const c_char,
    callback_mask: u32,
    conversion: u32,
}

const CTOR_PROPS: [ConstructorProperty; 3] = [
    ConstructorProperty {
        name: c"observedAttributes".as_ptr(),
        callback_mask: 1 << 4,
        conversion: 0,
    },
    ConstructorProperty {
        name: c"disabledFeatures".as_ptr(),
        callback_mask: 0,
        conversion: 1,
    },
    ConstructorProperty {
        name: c"formAssociated".as_ptr(),
        callback_mask: 0,
        conversion: 2,
    },
];

pub(crate) fn dom_signature(
    owner: &str,
    key: &str,
    action: pyv8c_web::Action,
) -> Option<&'static [pyv8c_web::protocol::service::Param]> {
    use pyv8c_web::Action;
    match (owner, key, action) {
        ("Document" | "ShadowRoot" | "Element", "customElementRegistry", Action::Get) => Some(&[]),
        _ => None,
    }
}

#[derive(Clone)]
struct Definition {
    name: String,
    observed_attrs: Vec<String>,
    cb_mask: u32,
}

#[derive(Default)]
struct Registry {
    realm: u32,
    by_name: HashMap<String, u64>,
    by_entry: HashMap<u64, Definition>,
    defining: bool,
    when_defined: HashMap<String, u64>,
}

enum Reaction {
    Upgrade {
        registry: u64,
        entry_id: u64,
        node: NodeId,
    },
    Callback {
        registry: u64,
        entry_id: u64,
        node: NodeId,
        callback_index: u32,
        old_doc: Option<NodeId>,
        new_doc: Option<NodeId>,
        attr_name: String,
        old_val: Option<String>,
        new_val: Option<String>,
    },
    ResolvePromise {
        registry: u64,
        entry_id: u64,
        ticket: u64,
    },
    DispatchEvent {
        node: NodeId,
        event: u64,
        brand: u32,
    },
}

#[derive(Default)]
pub(crate) struct RegistryState {
    next_entry: u64,
    default_registries: HashMap<u32, u64>,
    registries: HashMap<u64, Registry>,
    reactions: VecDeque<(u32, Reaction)>,
    // JS entered by a reaction may trigger another binding. Nested calls may
    // drain their own reactions, never the suspended caller's pending tail.
    batches: Vec<VecDeque<(u32, Reaction)>>,
    // Scratch buffers for C ABI borrows (valid until next call).
    text_buf: Vec<u16>,
    attr_buf: String,
    old_buf: String,
    new_buf: String,
}

#[repr(u32)]
#[derive(Default)]
pub(crate) enum ReactionKind {
    #[default]
    Done,
    Upgrade,
    Callback,
    ResolvePromise,
    DispatchEvent,
}

#[repr(C)]
#[derive(Default)]
pub(crate) struct ReactionStep {
    kind: ReactionKind,
    realm: u32,
    callback_index: u32,
    fallback_brand: u32,
    registry: u64,
    entry_id: u64,
    target: u64,
    args: [u64; 2],
    ticket: u64,
    attr_name: *const u8,
    attr_len: usize,
    old_val: *const u8,
    old_len: usize,
    new_val: *const u8,
    new_len: usize,
    has_old: bool,
    has_new: bool,
    arguments: u8,
    links: ServiceOutput,
}
const _: () =
    assert!(size_of::<ReactionStep>() == 184 && std::mem::offset_of!(ReactionStep, links) == 120);

impl RegistryState {
    pub(crate) fn has_any(&self) -> bool {
        !self.registries.is_empty()
    }
    pub(crate) fn release(&mut self, handle: u64) {
        if self.registries.remove(&handle).is_some() {
            self.default_registries.retain(|_, v| *v != handle);
        }
    }
    pub(crate) fn retire(
        &mut self,
        realm: u32,
        objects: &mut crate::runtime::objects::ObjectStore,
    ) {
        self.default_registries.remove(&realm);
        self.registries.retain(|_, reg| reg.realm != realm);
        for queue in std::iter::once(&mut self.reactions).chain(&mut self.batches) {
            queue.retain(|(target, reaction)| {
                if *target != realm {
                    return true;
                }
                if let Reaction::DispatchEvent { event, .. } = reaction {
                    objects.take_value(event);
                }
                false
            });
        }
    }
    pub(crate) fn has_reactions(&self) -> bool {
        !self.reactions.is_empty()
    }
    pub(crate) fn queue_event_reaction(
        &mut self,
        realm: u32,
        node: NodeId,
        event: u64,
        brand: u32,
    ) {
        self.reactions
            .push_back((realm, Reaction::DispatchEvent { node, event, brand }));
    }
    pub(crate) fn lookup_default(&self, realm: u32) -> Option<u64> {
        self.default_registries.get(&realm).copied()
    }
    pub(crate) fn lookup_by_name(&self, reg_handle: u64, name: &str) -> Option<u64> {
        self.registries.get(&reg_handle)?.by_name.get(name).copied()
    }
    pub(crate) fn entry_name(&self, reg_handle: u64, entry_id: u64) -> Option<&str> {
        Some(
            self.registries
                .get(&reg_handle)?
                .by_entry
                .get(&entry_id)?
                .name
                .as_str(),
        )
    }
}

fn parse_u16_list(mut text: &[u16]) -> Option<Vec<String>> {
    let mut out = Vec::new();
    while !text.is_empty() {
        let (prefix, rest) = text.split_at_checked(2)?;
        let len = usize::from(prefix[0]) | (usize::from(prefix[1]) << 16);
        let (word, rest) = rest.split_at_checked(len)?;
        out.push(String::from_utf16_lossy(word));
        text = rest;
    }
    Some(out)
}

fn dom_error(session: &mut Session, name: &str, msg: &str) -> EffectOutput {
    let brand = *session.plan.classes.get("DOMException").unwrap_or(&0);
    let obj = DomException::new(msg.into(), name.into()).into_object();
    let id = session.insert(obj);
    let mut out = EffectOutput::new(EffectKind::Throw, id);
    out.set_length(brand as usize);
    out
}

// Helper methods on EffectOutput accessed via crate::api::events.
impl Session {
    pub(crate) fn ensure_default_registry(&mut self, realm: u32) -> u64 {
        if let Some(&h) = self.custom_elements.default_registries.get(&realm) {
            return h;
        }
        let h = self.insert_owned(
            Cleanup::Registry,
            Object::host_object("CustomElementRegistry"),
        );
        self.custom_elements.default_registries.insert(realm, h);
        self.custom_elements.registries.insert(
            h,
            Registry {
                realm,
                ..Default::default()
            },
        );
        self.dom.tree.set_ce_collecting(true);
        h
    }

    pub(crate) fn custom_element_lookup_for_doc(
        &self,
        doc: NodeId,
        name: &str,
    ) -> Option<(u64, u64)> {
        let realm = self.dom.loading.owner(doc)?;
        let reg = self.custom_elements.lookup_default(realm)?;
        let entry = self.custom_elements.lookup_by_name(reg, name)?;
        Some((reg, entry))
    }

    pub(crate) fn custom_elements_effect(
        &mut self,
        owner: &str,
        key: &str,
        receiver: u64,
        realm: u32,
        callback: u64,
        text: &[u16],
    ) -> Option<EffectOutput> {
        if owner == "CustomElementRegistry" && key == "constructor" {
            let h = self.insert_owned(
                Cleanup::Registry,
                Object::host_object("CustomElementRegistry"),
            );
            self.custom_elements.registries.insert(
                h,
                Registry {
                    realm,
                    ..Default::default()
                },
            );
            self.dom.tree.set_ce_collecting(true);
            return Some(EffectOutput::new(EffectKind::Bind, h));
        }
        let name = String::from_utf16_lossy(text);
        match key {
            "get" => {
                let id = self
                    .custom_elements
                    .lookup_by_name(receiver, &name)
                    .unwrap_or(0);
                Some(EffectOutput::new(EffectKind::RegistryGet, id))
            }
            "getName" => {
                if callback == 0 {
                    return Some(EffectOutput::slice(
                        EffectKind::RegistryGetName,
                        &[] as &[u16],
                    ));
                }
                let found = self
                    .custom_elements
                    .registries
                    .get(&receiver)
                    .and_then(|r| r.by_entry.get(&callback))
                    .map(|d| d.name.as_str())
                    .unwrap_or("");
                self.custom_elements.text_buf.clear();
                self.custom_elements.text_buf.extend(found.encode_utf16());
                Some(EffectOutput::slice(
                    EffectKind::RegistryGetName,
                    &self.custom_elements.text_buf,
                ))
            }
            "whenDefined" => {
                if !is_valid_custom_element_name(&name) {
                    return Some(dom_error(
                        self,
                        "SyntaxError",
                        &format!(
                            "Failed to execute 'whenDefined' on 'CustomElementRegistry': '{name}' is not a valid custom element name."
                        ),
                    ));
                }
                if let Some(entry_id) = self.custom_elements.lookup_by_name(receiver, &name) {
                    let mut out = EffectOutput::new(EffectKind::RegistryWhenDefined, entry_id);
                    out.set_related(1);
                    return Some(out);
                }
                if let Some(&ticket) = self
                    .custom_elements
                    .registries
                    .get(&receiver)?
                    .when_defined
                    .get(&name)
                {
                    return Some(EffectOutput::new(EffectKind::RegistryWhenDefined, ticket));
                }
                let ticket = self.allocate_id();
                self.custom_elements
                    .registries
                    .get_mut(&receiver)?
                    .when_defined
                    .insert(name, ticket);
                Some(EffectOutput::new(EffectKind::RegistryWhenDefined, ticket))
            }
            "upgrade" => {
                let root = self.dom.node_id(callback)?;
                self.queue_upgrade_subtree(receiver, root);
                Some(EffectOutput::default())
            }
            _ => None,
        }
    }
}

#[unsafe(no_mangle)]
extern "C" fn bindings_default_registry(session: &Session, realm: u32) -> u64 {
    session.custom_elements.lookup_default(realm).unwrap_or(0)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_define_begin(
    session: *mut Session,
    _realm: u32,
    registry: u64,
    name_ptr: *const u16,
    name_len: usize,
    existing_entry: u64,
    is_ctor: bool,
    has_extends: bool,
    proto_props: *mut *const *const c_char,
    proto_count: *mut usize,
    ctor_props: *mut *const ConstructorProperty,
    ctor_count: *mut usize,
    error: *mut EffectOutput,
) -> bool {
    let Some(session) = (unsafe { session.as_mut() }) else {
        return false;
    };
    let name = if name_len == 0 {
        String::new()
    } else if name_ptr.is_null() {
        return false;
    } else {
        String::from_utf16_lossy(unsafe { slice::from_raw_parts(name_ptr, name_len) })
    };
    let fail = |s: &mut Session, kind: &str, msg: &str| -> bool {
        let out = if kind == "TypeError" {
            s.custom_elements.text_buf.clear();
            s.custom_elements.text_buf.extend(msg.encode_utf16());
            EffectOutput::slice(EffectKind::Text, &s.custom_elements.text_buf)
        } else {
            dom_error(s, kind, msg)
        };
        if !error.is_null() {
            unsafe { error.write(out) };
        }
        false
    };
    if !is_ctor {
        return fail(
            session,
            "TypeError",
            "Failed to execute 'define' on 'CustomElementRegistry': parameter 2 is not a constructor.",
        );
    }
    if !is_valid_custom_element_name(&name) {
        return fail(
            session,
            "SyntaxError",
            &format!(
                "Failed to execute 'define' on 'CustomElementRegistry': '{name}' is not a valid custom element name."
            ),
        );
    }
    let Some(reg) = session.custom_elements.registries.get(&registry) else {
        return false;
    };
    if reg.by_name.contains_key(&name) {
        return fail(
            session,
            "NotSupportedError",
            &format!(
                "Failed to execute 'define' on 'CustomElementRegistry': the name \"{name}\" has already been used with this registry"
            ),
        );
    }
    if existing_entry != 0 {
        return fail(
            session,
            "NotSupportedError",
            "Failed to execute 'define' on 'CustomElementRegistry': this constructor has already been used with this registry",
        );
    }
    if reg.defining {
        return fail(
            session,
            "NotSupportedError",
            "Failed to execute 'define' on 'CustomElementRegistry': a custom element definition is already running.",
        );
    }
    if has_extends {
        return fail(
            session,
            "NotSupportedError",
            "Failed to execute 'define' on 'CustomElementRegistry': customized built-in elements are not supported.",
        );
    }
    session
        .custom_elements
        .registries
        .get_mut(&registry)
        .unwrap()
        .defining = true;
    unsafe {
        if !proto_props.is_null() {
            *proto_props = PROTO_PROPS.as_ptr();
        }
        if !proto_count.is_null() {
            *proto_count = PROTO_PROPS.len();
        }
        if !ctor_props.is_null() {
            *ctor_props = CTOR_PROPS.as_ptr();
        }
        if !ctor_count.is_null() {
            *ctor_count = CTOR_PROPS.len();
        }
    }
    true
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_define_commit(
    session: *mut Session,
    _realm: u32,
    registry: u64,
    name_ptr: *const u16,
    name_len: usize,
    attrs_ptr: *const u16,
    attrs_len: usize,
    callback_mask: u32,
    ok: bool,
    entry_id_out: *mut u64,
    _error: *mut EffectOutput,
) -> bool {
    let Some(session) = (unsafe { session.as_mut() }) else {
        return false;
    };
    let Some(reg) = session.custom_elements.registries.get_mut(&registry) else {
        return false;
    };
    reg.defining = false;
    if !ok {
        return false;
    }
    let name = if name_len == 0 {
        String::new()
    } else {
        String::from_utf16_lossy(unsafe { slice::from_raw_parts(name_ptr, name_len) })
    };
    let attrs_slice = if attrs_len == 0 || attrs_ptr.is_null() {
        &[]
    } else {
        unsafe { slice::from_raw_parts(attrs_ptr, attrs_len) }
    };
    let observed_attrs = parse_u16_list(attrs_slice).unwrap_or_default();
    session.custom_elements.next_entry = session.custom_elements.next_entry.wrapping_add(1).max(1);
    let entry_id = session.custom_elements.next_entry;
    let reg = session
        .custom_elements
        .registries
        .get_mut(&registry)
        .unwrap();
    reg.by_name.insert(name.clone(), entry_id);
    reg.by_entry.insert(
        entry_id,
        Definition {
            name: name.clone(),
            observed_attrs,
            cb_mask: callback_mask,
        },
    );
    let waiter = reg.when_defined.remove(&name);
    let realm = reg.realm;
    unsafe {
        if !entry_id_out.is_null() {
            *entry_id_out = entry_id;
        }
    }
    // Queue upgrades for connected elements in the owning document.
    if let Some(doc_handle) = session
        .timelines
        .get(&realm)
        .and_then(|t| t.window)
        .map(|(_, d)| d)
        && let Some(doc) = session.dom.node_id(doc_handle)
    {
        session.queue_upgrade_subtree(registry, doc);
    }
    if let Some(ticket) = waiter {
        session.custom_elements.reactions.push_back((
            realm,
            Reaction::ResolvePromise {
                registry,
                entry_id,
                ticket,
            },
        ));
    }
    true
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_super_construct(
    session: *mut Session,
    realm: u32,
    registry: u64,
    entry_id: u64,
    out: *mut ServiceOutput,
) -> bool {
    let Some(session) = (unsafe { session.as_mut() }) else {
        return false;
    };
    let Some(name) = session
        .custom_elements
        .entry_name(registry, entry_id)
        .map(str::to_owned)
    else {
        return false;
    };
    let Some(doc_handle) = session
        .timelines
        .get(&realm)
        .and_then(|t| t.window)
        .map(|(_, d)| d)
    else {
        return false;
    };
    let Some(doc) = session.dom.node_id(doc_handle) else {
        return false;
    };
    session.dom.clear_links();
    let Ok(node) = session.dom.tree.create_element_raw(doc, &name) else {
        return false;
    };
    session
        .dom
        .tree
        .set_ce_state(node, CustomElementState::Custom, Some(entry_id));
    let Some(mut reply) = session.expose_node_output(node) else {
        return false;
    };
    session.export_links(&mut reply);
    unsafe { out.write(reply) };
    true
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_construct_fallback(
    session: *mut Session,
    realm: u32,
    registry: u64,
    entry_id: u64,
    out: *mut ServiceOutput,
) -> bool {
    let Some(session) = (unsafe { session.as_mut() }) else {
        return false;
    };
    let Some(name) = session
        .custom_elements
        .entry_name(registry, entry_id)
        .map(str::to_owned)
    else {
        return false;
    };
    let Some(doc_handle) = session
        .timelines
        .get(&realm)
        .and_then(|t| t.window)
        .map(|(_, d)| d)
    else {
        return false;
    };
    let Some(doc) = session.dom.node_id(doc_handle) else {
        return false;
    };
    session.dom.clear_links();
    let Ok(node) = session.dom.tree.create_element_raw(doc, &name) else {
        return false;
    };
    session.dom.tree.set_failed_unknown(node);
    let Some(mut reply) = session.expose_node_output(node) else {
        return false;
    };
    session.export_links(&mut reply);
    unsafe { out.write(reply) };
    true
}

impl Session {
    pub(crate) fn registry_value(&mut self, receiver: u64) -> Option<ServiceOutput> {
        use crate::bridge::service::{Kind, Value};
        let node = *self.dom.graph.nodes.get(&receiver)?;
        let doc = self.dom.tree.document(node);
        let Some(owner) = self.dom.loading.owner(doc) else {
            return self.output(Value::Null);
        };
        let reg = self.ensure_default_registry(owner);
        let brand = self.class_id("CustomElementRegistry")?;
        Some(ServiceOutput {
            kind: Kind::Object,
            brand,
            handle: reg,
            ..Default::default()
        })
    }
}
