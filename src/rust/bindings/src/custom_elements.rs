//! Owner-local custom element registries and reaction queues.
//! No V8 handles or JS objects live here: constructors and callbacks remain
//! in private V8 Maps on each registry wrapper.
use crate::{
    call::Session,
    events::{Kind as EffectKind, Output as EffectOutput},
    service::Output as ServiceOutput,
};
use pyv8c_web::{
    Object,
    exception::DomException,
    tree::{CeReaction, CustomElementState, NodeId, is_valid_custom_element_name},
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

const CTOR_PROPS: [*const c_char; 3] = [
    c"observedAttributes".as_ptr(),
    c"disabledFeatures".as_ptr(),
    c"formAssociated".as_ptr(),
];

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
    when_defined: HashMap<String, Vec<(u32, u64)>>,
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
    reactions: HashMap<u32, VecDeque<Reaction>>,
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
    links: ServiceOutput,
}
const _: () =
    assert!(size_of::<ReactionStep>() == 184 && std::mem::offset_of!(ReactionStep, links) == 120);

impl RegistryState {
    pub(crate) fn has_any(&self) -> bool {
        !self.registries.is_empty()
    }
    pub(crate) fn release(&mut self, handle: u64) {
        if let Some(reg) = self.registries.remove(&handle) {
            self.default_registries.retain(|_, &mut v| v != handle);
            let _ = reg;
        }
    }
    pub(crate) fn has_reactions(&self, realm: u32) -> bool {
        self.reactions.get(&realm).is_some_and(|q| !q.is_empty())
    }
    pub(crate) fn has_any_reactions(&self) -> bool {
        self.reactions.values().any(|q| !q.is_empty())
    }
    pub(crate) fn queue_event_reaction(
        &mut self,
        realm: u32,
        node: NodeId,
        event: u64,
        brand: u32,
    ) {
        self.reactions
            .entry(realm)
            .or_default()
            .push_back(Reaction::DispatchEvent { node, event, brand });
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

// Helper methods on EffectOutput accessed via crate::events.
impl Session {
    pub(crate) fn ensure_default_registry(&mut self, realm: u32) -> u64 {
        if let Some(&h) = self.custom_elements.default_registries.get(&realm) {
            return h;
        }
        let h = self.insert(Object::host_object("CustomElementRegistry"));
        self.custom_elements.default_registries.insert(realm, h);
        self.custom_elements.registries.insert(
            h,
            Registry {
                realm,
                ..Default::default()
            },
        );
        self.services.tree.set_ce_collecting(true);
        h
    }

    pub(crate) fn custom_element_lookup_for_doc(
        &self,
        doc: NodeId,
        name: &str,
    ) -> Option<(u64, u64)> {
        let realm = self.services.loading.owner(doc)?;
        let reg = self.custom_elements.lookup_default(realm)?;
        let entry = self.custom_elements.lookup_by_name(reg, name)?;
        Some((reg, entry))
    }

    pub(crate) fn drain_tree_ce_events(&mut self) {
        let events = self.services.tree.take_ce_events();
        if events.is_empty() || !self.custom_elements.has_any() {
            return;
        }
        for ev in events {
            match ev {
                CeReaction::Upgrade(node) => {
                    let doc = self.services.tree.document(node);
                    let Some(realm) = self.services.loading.owner(doc) else {
                        continue;
                    };
                    let tag = self.services.tree[node].name.clone();
                    if let Some(&reg) = self.custom_elements.default_registries.get(&realm)
                        && let Some(&entry_id) = self
                            .custom_elements
                            .registries
                            .get(&reg)
                            .and_then(|r| r.by_name.get(&tag))
                    {
                        self.custom_elements
                            .reactions
                            .entry(realm)
                            .or_default()
                            .push_back(Reaction::Upgrade {
                                registry: reg,
                                entry_id,
                                node,
                            });
                    }
                }
                CeReaction::Connected(node) => {
                    let doc = self.services.tree.document(node);
                    let Some(realm) = self.services.loading.owner(doc) else {
                        continue;
                    };
                    if let Some(entry_id) = self.services.tree[node].ce_def
                        && let Some(&reg) = self.custom_elements.default_registries.get(&realm)
                        && self
                            .custom_elements
                            .registries
                            .get(&reg)
                            .and_then(|r| r.by_entry.get(&entry_id))
                            .is_some_and(|d| (d.cb_mask & 1) != 0)
                    {
                        self.custom_elements
                            .reactions
                            .entry(realm)
                            .or_default()
                            .push_back(Reaction::Callback {
                                registry: reg,
                                entry_id,
                                node,
                                callback_index: 0,
                                old_doc: None,
                                new_doc: None,
                                attr_name: String::new(),
                                old_val: None,
                                new_val: None,
                            });
                    }
                }
                CeReaction::Disconnected(node) => {
                    let doc = self.services.tree.document(node);
                    let Some(realm) = self.services.loading.owner(doc) else {
                        continue;
                    };
                    if let Some(entry_id) = self.services.tree[node].ce_def
                        && let Some((&reg, def)) = self
                            .custom_elements
                            .default_registries
                            .iter()
                            .find_map(|(_, r)| {
                                self.custom_elements
                                    .registries
                                    .get(r)?
                                    .by_entry
                                    .get(&entry_id)
                                    .map(|d| (r, d))
                            })
                        && (def.cb_mask & 2) != 0
                    {
                        self.custom_elements
                            .reactions
                            .entry(realm)
                            .or_default()
                            .push_back(Reaction::Callback {
                                registry: reg,
                                entry_id,
                                node,
                                callback_index: 1,
                                old_doc: None,
                                new_doc: None,
                                attr_name: String::new(),
                                old_val: None,
                                new_val: None,
                            });
                    }
                }
                CeReaction::Adopted {
                    node,
                    old_doc,
                    new_doc,
                } => {
                    let Some(realm) = self
                        .services
                        .loading
                        .owner(old_doc)
                        .or_else(|| self.services.loading.owner(new_doc))
                    else {
                        continue;
                    };
                    if let Some(entry_id) = self.services.tree[node].ce_def
                        && let Some((&reg, def)) = self
                            .custom_elements
                            .registries
                            .iter()
                            .find_map(|(r, reg)| reg.by_entry.get(&entry_id).map(|d| (r, d)))
                        && (def.cb_mask & 8) != 0
                    {
                        self.custom_elements
                            .reactions
                            .entry(realm)
                            .or_default()
                            .push_back(Reaction::Callback {
                                registry: reg,
                                entry_id,
                                node,
                                callback_index: 3,
                                old_doc: Some(old_doc),
                                new_doc: Some(new_doc),
                                attr_name: String::new(),
                                old_val: None,
                                new_val: None,
                            });
                    }
                }
                CeReaction::AttributeChanged {
                    node,
                    name,
                    old_value,
                    new_value,
                } => {
                    let Some(entry_id) = self.services.tree[node].ce_def else {
                        continue;
                    };
                    let Some((reg, def)) =
                        self.custom_elements
                            .registries
                            .iter()
                            .find_map(|(&r, reg)| {
                                let d = reg.by_entry.get(&entry_id)?;
                                Some((r, d))
                            })
                    else {
                        continue;
                    };
                    if (def.cb_mask & 16) == 0 || !def.observed_attrs.iter().any(|a| a == &name) {
                        continue;
                    }
                    let realm = self
                        .custom_elements
                        .registries
                        .get(&reg)
                        .map_or(0, |r| r.realm);
                    self.custom_elements
                        .reactions
                        .entry(realm)
                        .or_default()
                        .push_back(Reaction::Callback {
                            registry: reg,
                            entry_id,
                            node,
                            callback_index: 4,
                            old_doc: None,
                            new_doc: None,
                            attr_name: name,
                            old_val: old_value,
                            new_val: new_value,
                        });
                }
            }
        }
    }

    pub(crate) fn queue_upgrade_subtree(&mut self, reg_handle: u64, root: NodeId) {
        let Some(reg) = self.custom_elements.registries.get(&reg_handle) else {
            return;
        };
        let realm = reg.realm;
        let candidates: Vec<(NodeId, u64)> = self
            .services
            .tree
            .shadow_including_subtree(root)
            .filter_map(|id| {
                let n = &self.services.tree[id];
                if n.kind == 1
                    && n.namespace == "http://www.w3.org/1999/xhtml"
                    && n.ce_state == CustomElementState::Undefined
                {
                    reg.by_name.get(&n.name).map(|&entry| (id, entry))
                } else {
                    None
                }
            })
            .collect();
        let queue = self.custom_elements.reactions.entry(realm).or_default();
        for (node, entry_id) in candidates {
            queue.push_back(Reaction::Upgrade {
                registry: reg_handle,
                entry_id,
                node,
            });
        }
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
            let h = self.insert(Object::host_object("CustomElementRegistry"));
            self.custom_elements.registries.insert(
                h,
                Registry {
                    realm,
                    ..Default::default()
                },
            );
            self.services.tree.set_ce_collecting(true);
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
                let ticket = self.allocate_id();
                self.custom_elements
                    .registries
                    .get_mut(&receiver)?
                    .when_defined
                    .entry(name)
                    .or_default()
                    .push((realm, ticket));
                Some(EffectOutput::new(EffectKind::RegistryWhenDefined, ticket))
            }
            "upgrade" => {
                let root = self.services.node_id(callback)?;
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
    ctor_props: *mut *const *const c_char,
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
    realm: u32,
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
    let waiters = reg.when_defined.remove(&name).unwrap_or_default();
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
        && let Some(doc) = session.services.node_id(doc_handle)
    {
        session.queue_upgrade_subtree(registry, doc);
    }
    for (w_realm, ticket) in waiters {
        session
            .custom_elements
            .reactions
            .entry(w_realm)
            .or_default()
            .push_back(Reaction::ResolvePromise {
                registry,
                entry_id,
                ticket,
            });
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
    let Some(doc) = session.services.node_id(doc_handle) else {
        return false;
    };
    session.services.clear_links();
    let Ok(node) = session.services.tree.create_element_raw(doc, &name) else {
        return false;
    };
    session
        .services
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
    let Some(doc) = session.services.node_id(doc_handle) else {
        return false;
    };
    session.services.clear_links();
    let Ok(node) = session.services.tree.create_element_raw(doc, &name) else {
        return false;
    };
    session.services.tree.set_failed_unknown(node);
    let Some(mut reply) = session.expose_node_output(node) else {
        return false;
    };
    session.export_links(&mut reply);
    unsafe { out.write(reply) };
    true
}

#[unsafe(no_mangle)]
extern "C" fn bindings_has_reactions(session: &Session, realm: u32) -> bool {
    session.custom_elements.has_reactions(realm)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_drain_reaction(
    session: *mut Session,
    realm: u32,
    step_out: *mut ReactionStep,
) -> bool {
    let Some(session) = (unsafe { session.as_mut() }) else {
        return false;
    };
    let Some(reaction) = session
        .custom_elements
        .reactions
        .get_mut(&realm)
        .and_then(VecDeque::pop_front)
    else {
        unsafe { step_out.write(ReactionStep::default()) };
        return true;
    };
    session.services.clear_links();
    let mut step = ReactionStep {
        realm,
        ..Default::default()
    };
    match reaction {
        Reaction::ResolvePromise {
            registry,
            entry_id,
            ticket,
        } => {
            step.kind = ReactionKind::ResolvePromise;
            step.registry = registry;
            step.entry_id = entry_id;
            step.ticket = ticket;
        }
        Reaction::DispatchEvent { node, event, brand } => {
            if !session.services.tree.contains_id(node) {
                unsafe { step_out.write(step) };
                return true;
            }
            let Some(handle) = session.expose_node_handle(node) else {
                unsafe { step_out.write(step) };
                return true;
            };
            step.kind = ReactionKind::DispatchEvent;
            step.target = handle;
            step.fallback_brand = brand;
            step.args[0] = event;
        }
        Reaction::Upgrade {
            registry,
            entry_id,
            node,
        } => {
            if !session.services.tree.contains_id(node)
                || session.services.tree[node].ce_state != CustomElementState::Undefined
            {
                unsafe { step_out.write(step) };
                return true;
            }
            let Some(handle) = session.expose_node_handle(node) else {
                unsafe { step_out.write(step) };
                return true;
            };
            step.kind = ReactionKind::Upgrade;
            step.registry = registry;
            step.entry_id = entry_id;
            step.target = handle;
        }
        Reaction::Callback {
            registry,
            entry_id,
            node,
            callback_index,
            old_doc,
            new_doc,
            attr_name,
            old_val,
            new_val,
        } => {
            if !session.services.tree.contains_id(node) {
                unsafe { step_out.write(step) };
                return true;
            }
            let Some(handle) = session.expose_node_handle(node) else {
                unsafe { step_out.write(step) };
                return true;
            };
            step.kind = ReactionKind::Callback;
            step.registry = registry;
            step.entry_id = entry_id;
            step.target = handle;
            step.callback_index = callback_index;
            if let Some(od) = old_doc
                && let Some(oh) = session.expose_node_handle(od)
            {
                step.args[0] = oh;
            }
            if let Some(nd) = new_doc
                && let Some(nh) = session.expose_node_handle(nd)
            {
                step.args[1] = nh;
            }
            if callback_index == 4 {
                session.custom_elements.attr_buf = attr_name;
                step.attr_name = session.custom_elements.attr_buf.as_ptr();
                step.attr_len = session.custom_elements.attr_buf.len();
                if let Some(ov) = old_val {
                    session.custom_elements.old_buf = ov;
                    step.old_val = session.custom_elements.old_buf.as_ptr();
                    step.old_len = session.custom_elements.old_buf.len();
                    step.has_old = true;
                }
                if let Some(nv) = new_val {
                    session.custom_elements.new_buf = nv;
                    step.new_val = session.custom_elements.new_buf.as_ptr();
                    step.new_len = session.custom_elements.new_buf.len();
                    step.has_new = true;
                }
            }
        }
    }
    session.export_links(&mut step.links);
    unsafe { step_out.write(step) };
    true
}

#[unsafe(no_mangle)]
extern "C" fn bindings_reaction_result(
    session: &mut Session,
    realm: u32,
    target: u64,
    entry_id: u64,
    ok: bool,
) {
    let Some(node) = session.services.node_id(target) else {
        return;
    };
    if !ok {
        session
            .services
            .tree
            .set_ce_state(node, CustomElementState::Failed, None);
        return;
    }
    session
        .services
        .tree
        .set_ce_state(node, CustomElementState::Custom, Some(entry_id));
    let Some((&reg, def)) = session
        .custom_elements
        .registries
        .iter()
        .find_map(|(r, reg)| reg.by_entry.get(&entry_id).map(|d| (r, d.clone())))
    else {
        return;
    };
    // Push post-upgrade callbacks to FRONT in reverse order so they run:
    //   1. attributeChangedCallback for each observed existing attribute
    //   2. connectedCallback (if connected)
    let mut front = Vec::new();
    if (def.cb_mask & 16) != 0 {
        for (name, val) in &session.services.tree[node].attrs {
            if def.observed_attrs.iter().any(|a| a == name) {
                front.push(Reaction::Callback {
                    registry: reg,
                    entry_id,
                    node,
                    callback_index: 4,
                    old_doc: None,
                    new_doc: None,
                    attr_name: name.clone(),
                    old_val: None,
                    new_val: Some(val.clone()),
                });
            }
        }
    }
    if (def.cb_mask & 1) != 0 && session.services.tree.connected(node) {
        front.push(Reaction::Callback {
            registry: reg,
            entry_id,
            node,
            callback_index: 0,
            old_doc: None,
            new_doc: None,
            attr_name: String::new(),
            old_val: None,
            new_val: None,
        });
    }
    let queue = session.custom_elements.reactions.entry(realm).or_default();
    for item in front.into_iter().rev() {
        queue.push_front(item);
    }
}
