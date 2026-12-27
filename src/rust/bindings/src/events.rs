//! Effect adapters own no V8 values: callbacks and wrapper associations stay in V8.
pub(crate) mod signals;
use crate::diagnostics::{Reporter, runtime_log};
use pyv8c_web::{
    Action,
    events::{Dispatch, Source, Step},
};
pub(crate) use signals::{aborted, attach, deadline, retire, take_due};
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(crate) struct Effects {
    next_callback: u64,
    next_cont: u64,
    signals: signals::Signals,
    dispatches: HashMap<u64, Dispatch>,
    composed_path_buf: Vec<u64>,
    pending_resets: HashMap<u64, u64>,
    resetting: HashSet<pyv8c_web::tree::NodeId>,
    pub(crate) clicking: HashSet<pyv8c_web::tree::NodeId>,
    pub(crate) constructing_form: HashSet<pyv8c_web::tree::NodeId>,
    continuations: HashMap<u64, Continuation>,
    text_buf: Vec<u16>,
}

enum Continuation {
    ClearConstructingForm(pyv8c_web::tree::NodeId),
    RequestSubmit {
        form_handle: u64,
        submitter_handle: u64,
    },
    Click {
        node: pyv8c_web::tree::NodeId,
        handle: u64,
        saved: Option<(Option<bool>, bool, bool, Option<pyv8c_web::tree::NodeId>)>,
        was_toggle: bool,
        trusted: bool,
    },
    Input(crate::input::InputCont),
}

impl Effects {
    pub(crate) fn has_pending_commands(&self, owner: u64) -> bool {
        self.signals.has_pending_commands(owner)
    }
    pub(crate) fn release(&mut self, id: u64) {
        self.dispatches.remove(&id);
        self.pending_resets.remove(&id);
        self.signals.release(id);
    }
    fn alloc_cont(&mut self, cont: Continuation) -> u64 {
        self.next_cont = self.next_cont.wrapping_add(1).max(1);
        let id = self.next_cont;
        self.continuations.insert(id, cont);
        id
    }
    pub(crate) fn alloc_input_cont(&mut self, cont: crate::input::InputCont) -> u64 {
        self.alloc_cont(Continuation::Input(cont))
    }
    pub(crate) fn click_cont(
        &mut self,
        node: pyv8c_web::tree::NodeId,
        handle: u64,
        saved: Option<(Option<bool>, bool, bool, Option<pyv8c_web::tree::NodeId>)>,
        was_toggle: bool,
        trusted: bool,
    ) -> u64 {
        self.alloc_cont(Continuation::Click {
            node,
            handle,
            saved,
            was_toggle,
            trusted,
        })
    }
}

pub(crate) fn store_commands(session: &mut Session, cmds: Vec<signals::Command>) -> Output {
    session.effects.signals.store_commands(cmds)
}

pub(crate) fn focus_transition_commands(
    session: &mut Session,
    prev: Option<pyv8c_web::tree::NodeId>,
    next: Option<pyv8c_web::tree::NodeId>,
    realm: u32,
) -> Option<Vec<signals::Command>> {
    let brand = *session.plan.classes.get("FocusEvent")?;
    let view = session
        .timelines
        .get(&realm)
        .and_then(|t| t.window)
        .map(|(w, _)| w)
        .unwrap_or(0);
    let time_stamp = session
        .timelines
        .get(&realm)
        .and_then(|t| t.clock.read("now"))
        .unwrap_or(0.0);
    let mut cmds = Vec::new();
    let mut push_focus_event = |target_node: pyv8c_web::tree::NodeId,
                                other_node: Option<pyv8c_web::tree::NodeId>,
                                kind: &str,
                                bubbles: bool|
     -> Option<()> {
        let target_handle = session.expose_node_handle(target_node)?;
        let related_target = if let Some(other) = other_node {
            let rt = session.services.tree.retarget_node(other, target_node);
            session.expose_node_handle(rt)?
        } else {
            0
        };
        let mut ev = events::focus_event(
            &kind.encode_utf16().collect::<Vec<_>>(),
            bubbles,
            false,
            true,
            events::UiInfo {
                view,
                detail: 0,
                which: 0,
            },
            related_target,
        );
        events::set_time_stamp(&mut ev, time_stamp);
        let ev_id = session.insert(ev);
        cmds.push(signals::create_cmd(brand, ev_id));
        cmds.push(signals::dispatch_event_cmd(target_handle, ev_id));
        Some(())
    };
    if let Some(p) = prev {
        push_focus_event(p, next, "blur", false)?;
        push_focus_event(p, next, "focusout", true)?;
    }
    if let Some(n) = next {
        push_focus_event(n, prev, "focus", false)?;
        push_focus_event(n, prev, "focusin", true)?;
    }
    Some(cmds)
}

use crate::{call::Session, reply};
use pyv8c_web::events::{self, Listener};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    slice,
};

#[repr(C)]
struct Args {
    receiver: u64,
    argument: u64,
    callback: u64,
    text: *const u16,
    length: usize,
    bits: u32,
    present: u32,
    values: *const u64,
    count: usize,
}
#[repr(u32)]
#[derive(Default)]
pub(crate) enum Kind {
    #[default]
    Undefined,
    Boolean,
    Integer,
    Text,
    Bind,
    Retain,
    Release,
    Associate,
    Invoke,
    Reference,
    Sequence,
    Throw,
    Enqueue,
    Schedule,
    Cancel,
    Detail,
    DetailSlot,
    Observer,
    Watch,
    Disconnect,
    Take,
    Handler,
    SetHandler,
    Commands,
    ThrowValue,
    Number,
    StoreDetail,
    RegistryGet,
    RegistryGetName,
    RegistryWhenDefined,
}
#[repr(C)]
#[derive(Default)]
pub(crate) struct Output {
    kind: Kind,
    release: bool,
    checkpoint: bool,
    handler: u8,
    refresh: bool,
    value: u64,
    data: *const std::ffi::c_void,
    length: usize,
    related: u64,
}
const _: () = assert!(size_of::<Args>() == 64 && size_of::<Output>() == 40);

impl Output {
    pub(crate) fn new(kind: Kind, value: u64) -> Self {
        Self {
            kind,
            value,
            ..Default::default()
        }
    }
    pub(crate) fn set_length(&mut self, length: usize) {
        self.length = length;
    }
    pub(crate) fn set_related(&mut self, related: u64) {
        self.related = related;
    }
    pub(crate) fn set_handler(&mut self, handler: u8) {
        self.handler = handler;
    }
    fn boolean(value: bool) -> Self {
        Self::new(Kind::Boolean, value.into())
    }
    pub(crate) fn slice<T>(kind: Kind, values: &[T]) -> Self {
        Self {
            kind,
            data: values.as_ptr().cast(),
            length: values.len(),
            ..Default::default()
        }
    }
}

fn handler(s: &mut Session, receiver: u64, key: &str, action: Action, set: bool) -> Option<Output> {
    let target = s.objects.get_mut(&receiver)?;
    let kind = key.encode_utf16().collect::<Vec<_>>();
    let old = events::handler(target, &kind);
    if action == Action::Get {
        return Some(Output::new(Kind::Handler, old.unwrap_or_default()));
    }
    let id = match (old, set) {
        (None, false) => return Some(Output::default()),
        (Some(id), false) => {
            events::remove(target, &kind, id, false)?;
            id
        }
        (Some(id), true) => id,
        (None, true) => {
            s.effects.next_callback = s.effects.next_callback.checked_add(1)?;
            let callback = s.effects.next_callback;
            if !events::add(
                target,
                &kind,
                Listener {
                    callback,
                    capture: false,
                    once: false,
                    passive: false,
                    handler: true,
                    signal: 0,
                },
            ) {
                return None;
            }
            callback
        }
    };
    Some(Output {
        refresh: s.effects.signals.changed(target, receiver),
        ..Output::new(Kind::SetHandler, id)
    })
}

fn begin(
    session: &mut Session,
    slot: u32,
    args: &Args,
    text: &[u16],
    values: &[u64],
) -> Option<Output> {
    let reporter = Reporter::for_session(session);
    let plan = session.plan.clone();
    let index = plan.slots.get(slot as usize)?;
    if index.kind != crate::plan::CALLBACK {
        return None;
    }
    let owner = plan.name(plan.interfaces.get(index.owner as usize)?.name);
    let key = plan.name(index.member);
    if owner == "MutationObserver" {
        return super::service::observer::operation(
            session,
            key,
            args.receiver,
            args.argument,
            args.bits,
            args.present,
            text,
        );
    }
    let receiver = args.receiver;
    if let Some(name) = key.strip_prefix("on") {
        let output = handler(
            session,
            receiver,
            name,
            plan.calls[slot as usize].action,
            args.present != 0,
        );
        if name == "message" && args.present != 0 {
            session.messages.start(receiver);
        }
        return output;
    }
    if owner == "CustomElementRegistry" {
        return session.custom_elements_effect(
            owner,
            key,
            args.receiver,
            u32::try_from(args.argument).ok()?,
            args.callback,
            text,
        );
    }
    if owner == "HTMLFormElement" && key == "reset" {
        let form_node = session.services.node_id(receiver)?;
        if !session.effects.resetting.insert(form_node) {
            return Some(Output::default());
        }
        return Some(
            session
                .effects
                .signals
                .dispatch_command(receiver, c"reset".as_ptr()),
        );
    }
    if key == "checkValidity" || key == "reportValidity" {
        let node = session.services.node_id(receiver)?;
        if owner == "HTMLFormElement" {
            let invalid = session.services.tree.invalid_controls(node);
            if invalid.is_empty() {
                return Some(Output::boolean(true));
            }
            session.services.clear_links();
            let mut cmds = Vec::new();
            let ev_brand = *plan.classes.get("Event")?;
            for inv_node in invalid {
                let Some(inv_handle) = session.expose_node_handle(inv_node) else {
                    continue;
                };
                let ev_obj = events::event(
                    &"invalid".encode_utf16().collect::<Vec<_>>(),
                    false,
                    true,
                    false,
                    false,
                );
                let ev_id = session.insert(ev_obj);
                cmds.push(signals::create_cmd(ev_brand, ev_id));
                cmds.push(signals::dispatch_event_cmd(inv_handle, ev_id));
            }
            session.queue_data_links();
            let mut out = session.effects.signals.store_commands(cmds);
            out.set_handler(1);
            out.value = 0;
            return Some(out);
        }
        if !session.services.tree.will_validate(node)
            || session.services.tree.validity(node).valid()
        {
            return Some(Output::boolean(true));
        }
        let ev_brand = *plan.classes.get("Event")?;
        let ev_obj = events::event(
            &"invalid".encode_utf16().collect::<Vec<_>>(),
            false,
            true,
            false,
            false,
        );
        let ev_id = session.insert(ev_obj);
        let cmds = vec![
            signals::create_cmd(ev_brand, ev_id),
            signals::dispatch_event_cmd(receiver, ev_id),
        ];
        let mut out = session.effects.signals.store_commands(cmds);
        out.set_handler(1);
        out.value = 0;
        return Some(out);
    }
    if owner == "HTMLFormElement" && key == "requestSubmit" {
        let form_node = session.services.node_id(receiver)?;
        let submitter_handle = values.first().copied().unwrap_or(0);
        let submitter_node = if submitter_handle != 0 {
            let sn = session.services.node_id(submitter_handle)?;
            if let Err(err) = session.services.tree.validate_submitter(form_node, sn) {
                let (name, msg) = match err {
                    pyv8c_web::tree::FormSubmitError::InvalidSubmitter => {
                        ("TypeError", "The specified element is not a submit button.")
                    }
                    pyv8c_web::tree::FormSubmitError::NotOwned => (
                        "NotFoundError",
                        "The specified element is not owned by this form element.",
                    ),
                };
                if name == "TypeError" {
                    return None;
                }
                let ex = pyv8c_web::exception::DomException::new(msg.into(), name.into());
                return Some(Output {
                    kind: Kind::Throw,
                    length: *plan.classes.get("DOMException")? as usize,
                    value: session.insert(ex.into_object()),
                    ..Default::default()
                });
            }
            Some(sn)
        } else {
            None
        };
        if !session.services.tree.connected(form_node) {
            return Some(Output::default());
        }
        if !session
            .services
            .tree
            .form_no_validate(form_node, submitter_node)
        {
            let invalid = session.services.tree.invalid_controls(form_node);
            if !invalid.is_empty() {
                session.services.clear_links();
                let ev_brand = *plan.classes.get("Event")?;
                let mut cmds = Vec::new();
                for inv_node in invalid {
                    let Some(inv_handle) = session.expose_node_handle(inv_node) else {
                        continue;
                    };
                    let ev_obj = events::event(
                        &"invalid".encode_utf16().collect::<Vec<_>>(),
                        false,
                        true,
                        false,
                        false,
                    );
                    let ev_id = session.insert(ev_obj);
                    cmds.push(signals::create_cmd(ev_brand, ev_id));
                    cmds.push(signals::dispatch_event_cmd(inv_handle, ev_id));
                }
                session.queue_data_links();
                return Some(session.effects.signals.store_commands(cmds));
            }
        }
        let sub_brand = *plan.classes.get("SubmitEvent")?;
        let mut sub_ev = events::event_with_interface(
            "SubmitEvent",
            Some("Event"),
            &"submit".encode_utf16().collect::<Vec<_>>(),
            true,
            true,
            false,
        );
        if let Some(ev) = events::state_mut(&mut sub_ev) {
            ev.submitter = submitter_handle;
        }
        let ev_id = session.insert(sub_ev);
        let cont = session.effects.alloc_cont(Continuation::RequestSubmit {
            form_handle: receiver,
            submitter_handle,
        });
        let cmds = vec![
            signals::create_cmd(sub_brand, ev_id),
            signals::dispatch_event_cmd(receiver, ev_id),
            signals::continue_cmd(cont),
        ];
        return Some(session.effects.signals.store_commands(cmds));
    }
    if owner == "HTMLFormElement" && key == "submit" {
        let form_node = session.services.node_id(receiver)?;
        if !session.services.tree.connected(form_node) {
            return Some(Output::default());
        }
        let cmds = build_formdata_event_commands(session, receiver, 0)?;
        return Some(session.effects.signals.store_commands(cmds));
    }
    if owner == "HTMLElement" && key == "focus" {
        let node = session.services.node_id(receiver)?;
        let viewport = session.services.viewport(node);
        if !session.services.tree.is_focusable(node, viewport) {
            return Some(Output::default());
        }
        let doc = session.services.tree.document(node);
        let prev = session.services.tree.focused_node(doc);
        if prev == Some(node) {
            return Some(Output::default());
        }
        session.services.tree.set_focus(doc, Some(node));
        let realm = session.services.loading.owner(doc).unwrap_or(0);
        session.services.clear_links();
        let cmds = focus_transition_commands(session, prev, Some(node), realm)?;
        session.queue_data_links();
        return Some(session.effects.signals.store_commands(cmds));
    }
    if owner == "HTMLElement" && key == "blur" {
        let node = session.services.node_id(receiver)?;
        let doc = session.services.tree.document(node);
        let prev = session.services.tree.focused_node(doc);
        if prev != Some(node) {
            return Some(Output::default());
        }
        session.services.tree.set_focus(doc, None);
        let realm = session.services.loading.owner(doc).unwrap_or(0);
        session.services.clear_links();
        let cmds = focus_transition_commands(session, prev, None, realm)?;
        session.queue_data_links();
        return Some(session.effects.signals.store_commands(cmds));
    }
    if owner == "HTMLElement" && key == "click" {
        let node = session.services.node_id(receiver)?;
        if session.services.tree.is_disabled_control(node) || !session.effects.clicking.insert(node)
        {
            return Some(Output::default());
        }
        let saved = session.services.tree.snapshot_check_state(node);
        let was_toggle = session.services.tree.pre_activate_toggle(node);
        let ev_brand = *plan
            .classes
            .get("PointerEvent")
            .or_else(|| plan.classes.get("MouseEvent"))
            .or_else(|| plan.classes.get("Event"))?;
        let mut ev = events::pointer_event(
            &"click".encode_utf16().collect::<Vec<_>>(),
            true,
            true,
            true,
            events::UiInfo::default(),
            events::MouseInfo::default(),
            events::PointerInfo {
                width: 1.0,
                height: 1.0,
                ..Default::default()
            },
            0,
        );
        if let Some(state) = events::state_mut(&mut ev) {
            state.trusted = false;
            state.synthetic_click = true;
        }
        let ev_id = session.insert(ev);
        let cont = session
            .effects
            .click_cont(node, receiver, saved, was_toggle, false);
        let cmds = vec![
            signals::create_cmd(ev_brand, ev_id),
            signals::dispatch_event_cmd(receiver, ev_id),
            signals::continue_cmd(cont),
        ];
        return Some(session.effects.signals.store_commands(cmds));
    }
    if matches!(owner, "AbortController" | "AbortSignal" | "Request") {
        return signals::operation(session, owner, key, args, values);
    }
    let flag = |bit: u32| args.bits & (1 << bit) != 0;
    if key == "constructor" {
        let time_stamp = u32::try_from(args.argument)
            .ok()
            .and_then(|realm| session.timelines.get(&realm))
            .and_then(|t| t.clock.read("now"))
            .unwrap_or(0.0);
        let mut object = if owner == "EventTarget" {
            events::target()
        } else if owner == "MessageEvent" {
            let [last_id_span, origin_span, source_handle, _user_activation] = values else {
                return None;
            };
            let source = *source_handle;
            let valid_source = source == 0
                || session
                    .timelines
                    .values()
                    .any(|t| t.window.is_some_and(|(w, _)| w == source))
                || crate::messaging::valid_port(session, source);
            if !valid_source {
                return None;
            }
            let slice_from = |span: u64| -> Option<&[u16]> {
                let off = (span >> 32) as usize;
                let len = (span & 0xffff_ffff) as usize;
                text.get(off..off.checked_add(len)?)
            };
            let last_event_id = slice_from(*last_id_span)?.to_vec();
            let origin = slice_from(*origin_span)?.to_vec();
            let event_type = text.get(..(*last_id_span >> 32) as usize)?;
            let mut obj = events::message_event(event_type);
            if let Some(ev) = events::state_mut(&mut obj) {
                ev.bubbles = flag(0);
                ev.cancelable = flag(1);
                ev.composed = flag(2);
                ev.time_stamp = time_stamp;
            }
            let id = session.insert(obj);
            session.messages.event_meta.insert(
                id,
                crate::messaging::EventMeta {
                    origin,
                    last_event_id,
                    source,
                },
            );
            return Some(Output::new(Kind::Bind, id));
        } else if owner == "ErrorEvent" {
            let [colno_bits, file_span, lineno_bits, msg_span] = values else {
                return None;
            };
            let slice_from = |span: u64| -> Option<&[u16]> {
                let off = (span >> 32) as usize;
                let len = (span & 0xffff_ffff) as usize;
                text.get(off..off.checked_add(len)?)
            };
            let filename = slice_from(*file_span)?.to_vec();
            let message = slice_from(*msg_span)?.to_vec();
            let file_off = (*file_span >> 32) as usize;
            let event_type = text.get(..file_off)?;
            let to_u32 =
                |bits: u64| f64::from_bits(bits).trunc().rem_euclid(4_294_967_296.0) as u32;
            events::error_event(
                event_type,
                flag(0),
                flag(1),
                flag(2),
                time_stamp,
                events::ErrorInfo {
                    message,
                    filename,
                    lineno: to_u32(*lineno_bits),
                    colno: to_u32(*colno_bits),
                },
            )
        } else if owner == "FormDataEvent" {
            let mut obj = events::event_with_interface(
                "FormDataEvent",
                Some("Event"),
                text,
                flag(0),
                flag(1),
                flag(2),
            );
            events::set_time_stamp(&mut obj, time_stamp);
            obj
        } else if owner == "SubmitEvent" {
            let mut obj = events::event_with_interface(
                "SubmitEvent",
                Some("Event"),
                text,
                flag(0),
                flag(1),
                flag(2),
            );
            events::set_time_stamp(&mut obj, time_stamp);
            if let Some(ev) = events::state_mut(&mut obj) {
                ev.submitter = values.first().copied().unwrap_or(0);
            }
            obj
        } else if owner == "UIEvent" {
            let [detail_bits, view_handle] = values else {
                return None;
            };
            let to_i32 = |bits: u64| {
                let n = f64::from_bits(bits);
                if n.is_finite() {
                    n.trunc().rem_euclid(4_294_967_296.0) as u32 as i32
                } else {
                    0
                }
            };
            let mut obj = events::ui_event(
                text,
                flag(0),
                flag(1),
                flag(2),
                events::UiInfo {
                    view: *view_handle,
                    detail: to_i32(*detail_bits),
                    which: 0,
                },
            );
            events::set_time_stamp(&mut obj, time_stamp);
            obj
        } else if owner == "FocusEvent" {
            let [detail_bits, view_handle, related_target] = values else {
                return None;
            };
            let to_i32 = |bits: u64| {
                let n = f64::from_bits(bits);
                if n.is_finite() {
                    n.trunc().rem_euclid(4_294_967_296.0) as u32 as i32
                } else {
                    0
                }
            };
            let mut obj = events::focus_event(
                text,
                flag(0),
                flag(1),
                flag(2),
                events::UiInfo {
                    view: *view_handle,
                    detail: to_i32(*detail_bits),
                    which: 0,
                },
                *related_target,
            );
            events::set_time_stamp(&mut obj, time_stamp);
            obj
        } else if owner == "MouseEvent" {
            let [
                detail_bits,
                view_handle,
                button_bits,
                buttons_bits,
                client_x_bits,
                client_y_bits,
                movement_x_bits,
                movement_y_bits,
                related_target,
                screen_x_bits,
                screen_y_bits,
            ] = values
            else {
                return None;
            };
            let to_i32 = |bits: u64| {
                let n = f64::from_bits(bits);
                if n.is_finite() {
                    n.trunc().rem_euclid(4_294_967_296.0) as u32 as i32
                } else {
                    0
                }
            };
            let to_i16 = |bits: u64| {
                let n = f64::from_bits(bits);
                if n.is_finite() {
                    n.trunc().rem_euclid(65_536.0) as u16 as i16
                } else {
                    0
                }
            };
            let to_u16 = |bits: u64| {
                let n = f64::from_bits(bits);
                if n.is_finite() {
                    n.trunc().rem_euclid(65_536.0) as u16
                } else {
                    0
                }
            };
            let client_x = f64::from_bits(*client_x_bits);
            let client_y = f64::from_bits(*client_y_bits);
            let button = to_i16(*button_bits);
            let which = if button >= 0 {
                (i32::from(button) + 1) as u32
            } else {
                0
            };
            let mut obj = events::mouse_event(
                text,
                flag(0),
                flag(1),
                flag(2),
                events::UiInfo {
                    view: *view_handle,
                    detail: to_i32(*detail_bits),
                    which,
                },
                events::MouseInfo {
                    client_x,
                    client_y,
                    screen_x: f64::from_bits(*screen_x_bits),
                    screen_y: f64::from_bits(*screen_y_bits),
                    page_x: client_x,
                    page_y: client_y,
                    offset_x: client_x,
                    offset_y: client_y,
                    movement_x: to_i32(*movement_x_bits),
                    movement_y: to_i32(*movement_y_bits),
                    button,
                    buttons: to_u16(*buttons_bits),
                    alt_key: flag(5),
                    ctrl_key: flag(6),
                    meta_key: flag(7),
                    shift_key: flag(8),
                },
                *related_target,
            );
            events::set_time_stamp(&mut obj, time_stamp);
            obj
        } else if owner == "PointerEvent" {
            let [
                detail_bits,
                view_handle,
                button_bits,
                buttons_bits,
                client_x_bits,
                client_y_bits,
                movement_x_bits,
                movement_y_bits,
                related_target,
                screen_x_bits,
                screen_y_bits,
                height_bits,
                pointer_id_bits,
                pointer_type_span,
                pressure_bits,
                tangential_pressure_bits,
                tilt_x_bits,
                tilt_y_bits,
                twist_bits,
                width_bits,
            ] = values
            else {
                return None;
            };
            let to_i32 = |bits: u64| {
                let n = f64::from_bits(bits);
                if n.is_finite() {
                    n.trunc().rem_euclid(4_294_967_296.0) as u32 as i32
                } else {
                    0
                }
            };
            let to_i16 = |bits: u64| {
                let n = f64::from_bits(bits);
                if n.is_finite() {
                    n.trunc().rem_euclid(65_536.0) as u16 as i16
                } else {
                    0
                }
            };
            let to_u16 = |bits: u64| {
                let n = f64::from_bits(bits);
                if n.is_finite() {
                    n.trunc().rem_euclid(65_536.0) as u16
                } else {
                    0
                }
            };
            let ptype_off = (*pointer_type_span >> 32) as usize;
            let ptype_len = (*pointer_type_span & 0xffff_ffff) as usize;
            let event_type = text.get(..ptype_off)?;
            let pointer_type =
                String::from_utf16_lossy(text.get(ptype_off..ptype_off.checked_add(ptype_len)?)?);
            let client_x = f64::from_bits(*client_x_bits);
            let client_y = f64::from_bits(*client_y_bits);
            let button = to_i16(*button_bits);
            let which = if button >= 0 {
                (i32::from(button) + 1) as u32
            } else {
                0
            };
            let mut obj = events::pointer_event(
                event_type,
                flag(0),
                flag(1),
                flag(2),
                events::UiInfo {
                    view: *view_handle,
                    detail: to_i32(*detail_bits),
                    which,
                },
                events::MouseInfo {
                    client_x,
                    client_y,
                    screen_x: f64::from_bits(*screen_x_bits),
                    screen_y: f64::from_bits(*screen_y_bits),
                    page_x: client_x,
                    page_y: client_y,
                    offset_x: client_x,
                    offset_y: client_y,
                    movement_x: to_i32(*movement_x_bits),
                    movement_y: to_i32(*movement_y_bits),
                    button,
                    buttons: to_u16(*buttons_bits),
                    alt_key: flag(5),
                    ctrl_key: flag(6),
                    meta_key: flag(7),
                    shift_key: flag(8),
                },
                events::PointerInfo {
                    pointer_id: to_i32(*pointer_id_bits),
                    width: f64::from_bits(*width_bits),
                    height: f64::from_bits(*height_bits),
                    pressure: f64::from_bits(*pressure_bits) as f32,
                    tangential_pressure: f64::from_bits(*tangential_pressure_bits) as f32,
                    tilt_x: to_i32(*tilt_x_bits),
                    tilt_y: to_i32(*tilt_y_bits),
                    twist: to_i32(*twist_bits),
                    pointer_type,
                    is_primary: flag(19),
                },
                *related_target,
            );
            events::set_time_stamp(&mut obj, time_stamp);
            obj
        } else {
            let mut obj = events::event(text, flag(0), flag(1), flag(2), owner == "CustomEvent");
            events::set_time_stamp(&mut obj, time_stamp);
            obj
        };
        if owner == "ProgressEvent" {
            let [loaded, total] = values else { return None };
            let loaded = f64::from_bits(*loaded);
            let total = f64::from_bits(*total);
            if !loaded.is_finite() || !total.is_finite() {
                return None;
            }
            object = events::progress(
                object,
                events::Progress {
                    computable: flag(3),
                    loaded,
                    total,
                },
            );
        }
        return Some(Output::new(Kind::Bind, session.insert(object)));
    }
    if matches!(owner, "Window" | "WorkerGlobalScope") {
        if key == "queueMicrotask" {
            runtime_log!(reporter, 0, "microtask.enqueued", {"realm":args.argument});
            return Some(Output::new(Kind::Enqueue, 0));
        }
        let timeline = session
            .timelines
            .get_mut(&u32::try_from(args.argument).ok()?)?;
        return match key {
            "setTimeout" | "setInterval" => {
                if args.present == 0 {
                    return Some(Output::new(Kind::Integer, 0));
                }
                let id = timeline.timers.schedule(
                    args.bits as i32,
                    key == "setInterval",
                    std::time::Instant::now(),
                )?;
                runtime_log!(reporter, 0, "timer.scheduled", {"realm":args.argument,"timer":id,"delay_ms":args.bits as i32,"repeat":key == "setInterval"});
                Some(Output::new(Kind::Schedule, id.into()))
            }
            "clearTimeout" | "clearInterval" if timeline.timers.cancel(args.bits) => {
                runtime_log!(reporter, 0, "timer.cancelled", {"realm":args.argument,"timer":args.bits});
                Some(Output::new(Kind::Cancel, args.bits.into()))
            }
            "clearTimeout" | "clearInterval" => Some(Output::default()),
            _ => None,
        };
    }
    let add = key == "addEventListener";
    if add || key == "removeEventListener" {
        if args.present == 0 {
            return Some(Output::default());
        }
        if add && args.argument != 0 && aborted(session, args.argument) {
            return Some(Output::default());
        }
        let target = session.objects.get_mut(&receiver)?;
        let callback = args.callback;
        if add {
            let callback = if callback == 0 {
                session.effects.next_callback = session.effects.next_callback.checked_add(1)?;
                session.effects.next_callback
            } else {
                callback
            };
            let listener = Listener {
                callback,
                capture: flag(0),
                once: flag(1),
                passive: flag(2),
                signal: args.argument,
                handler: false,
            };
            if events::add(target, text, listener) {
                runtime_log!(reporter, 0, "event.listener.added", {"target":receiver,"event_type":String::from_utf16_lossy(text),"callback":callback,"capture":flag(0),"once":flag(1),"passive":flag(2)});
                let mut out = if args.callback == 0 {
                    Output::new(Kind::Retain, callback)
                } else {
                    Output::default()
                };
                out.refresh = session.effects.signals.changed(target, receiver);
                if args.argument != 0 {
                    session.effects.signals.watch(receiver, args.argument)?;
                    out.related = args.argument;
                }
                return Some(out);
            }
        } else if callback != 0
            && let Some(l) = events::remove(target, text, callback, flag(0))
        {
            runtime_log!(reporter, 0, "event.listener.removed", {"target":receiver,"event_type":String::from_utf16_lossy(text),"callback":callback});
            let mut out = if events::retained(target, callback) {
                Output::default()
            } else {
                Output::new(Kind::Release, callback)
            };
            out.refresh = session.effects.signals.changed(target, receiver);
            if l.signal != 0 && !events::observes(target, l.signal) {
                session.effects.signals.unwatch(receiver, l.signal);
                out.related = l.signal;
                out.release = true;
            }
            return Some(out);
        }
        return Some(Output::default());
    }
    if key == "dispatchEvent" {
        if receiver == args.argument {
            return None;
        }
        let event = events::state(session.objects.get(&args.argument)?)?;
        if event.current_target != 0 {
            let error = pyv8c_web::exception::DomException::new(
                "Failed to execute 'dispatchEvent' on 'EventTarget': The event is already being dispatched.".into(),
                "InvalidStateError".into(),
            );
            return Some(Output {
                kind: Kind::Throw,
                length: *plan.classes.get("DOMException")? as usize,
                value: session.insert(error.into_object()),
                ..Default::default()
            });
        };
        return dispatch(session, receiver, args.argument, Source::Script);
    }
    if owner == "MessageEvent"
        && plan.calls[slot as usize].action == Action::Get
        && key != "isTrusted"
        && let Some(meta) = session.messages.event_meta.get(&receiver)
    {
        return Some(match key {
            "data" => Output::new(Kind::DetailSlot, 0),
            "ports" => Output::new(Kind::DetailSlot, 1),
            "origin" => Output::slice(Kind::Text, &meta.origin),
            "lastEventId" => Output::slice(Kind::Text, &meta.last_event_id),
            "source" => Output::new(Kind::Reference, meta.source),
            _ => return None,
        });
    }
    if owner == "MessageEvent" && key == "initMessageEvent" {
        let [type_span, origin_span, last_id_span, source_handle] = values else {
            return None;
        };
        let source = *source_handle;
        let valid_source = source == 0
            || session
                .timelines
                .values()
                .any(|t| t.window.is_some_and(|(w, _)| w == source))
            || crate::messaging::valid_port(session, source);
        if !valid_source {
            return None;
        }
        let slice_from = |span: u64| -> Option<&[u16]> {
            let off = (span >> 32) as usize;
            let len = (span & 0xffff_ffff) as usize;
            text.get(off..off.checked_add(len)?)
        };
        let event_type = slice_from(*type_span)?;
        let origin = slice_from(*origin_span)?.to_vec();
        let last_event_id = slice_from(*last_id_span)?.to_vec();
        let event = session.objects.get_mut(&receiver)?;
        if !events::init_event(event, event_type, flag(1), flag(2)) {
            return Some(Output::default());
        }
        session.messages.event_meta.insert(
            receiver,
            crate::messaging::EventMeta {
                origin,
                last_event_id,
                source,
            },
        );
        return Some(Output::new(Kind::StoreDetail, 0));
    }
    if key == "pointerType" {
        let s = session
            .objects
            .get(&receiver)
            .and_then(events::state)?
            .pointer
            .as_ref()?
            .pointer_type
            .clone();
        session.effects.text_buf.clear();
        session.effects.text_buf.extend(s.encode_utf16());
        return Some(Output::slice(Kind::Text, &session.effects.text_buf));
    }
    let event = session.objects.get_mut(&receiver)?;
    if matches!(key, "initEvent" | "initCustomEvent") {
        let updated = events::init_event(event, text, flag(1), flag(2));
        return Some(if updated && key == "initCustomEvent" {
            Output::new(Kind::StoreDetail, 0)
        } else {
            Output::default()
        });
    }
    if plan.calls[slot as usize].action == Action::Set {
        match key {
            "cancelBubble" if flag(0) => events::stop(event, false),
            "returnValue" if !flag(0) => events::prevent_default(event),
            "cancelBubble" | "returnValue" => {}
            _ => return None,
        }
        return Some(Output::default());
    }
    let state = events::state(event)?;
    Some(match key {
        "detail" => {
            if let Some(ui) = state.ui.as_ref() {
                Output::new(Kind::Number, f64::from(ui.detail).to_bits())
            } else {
                Output::new(Kind::Detail, 0)
            }
        }
        "error" | "formData" => Output::new(Kind::Detail, 0),
        "view" => Output::new(Kind::Reference, state.ui.as_ref()?.view),
        "which" => Output::new(Kind::Integer, state.ui.as_ref()?.which.into()),
        "relatedTarget" => Output::new(Kind::Reference, state.related_target),
        "clientX" | "x" => Output::new(Kind::Number, state.mouse.as_ref()?.client_x.to_bits()),
        "clientY" | "y" => Output::new(Kind::Number, state.mouse.as_ref()?.client_y.to_bits()),
        "screenX" => Output::new(Kind::Number, state.mouse.as_ref()?.screen_x.to_bits()),
        "screenY" => Output::new(Kind::Number, state.mouse.as_ref()?.screen_y.to_bits()),
        "pageX" => Output::new(Kind::Number, state.mouse.as_ref()?.page_x.to_bits()),
        "pageY" => Output::new(Kind::Number, state.mouse.as_ref()?.page_y.to_bits()),
        "offsetX" => Output::new(Kind::Number, state.mouse.as_ref()?.offset_x.to_bits()),
        "offsetY" => Output::new(Kind::Number, state.mouse.as_ref()?.offset_y.to_bits()),
        "movementX" => Output::new(
            Kind::Number,
            f64::from(state.mouse.as_ref()?.movement_x).to_bits(),
        ),
        "movementY" => Output::new(
            Kind::Number,
            f64::from(state.mouse.as_ref()?.movement_y).to_bits(),
        ),
        "button" => Output::new(
            Kind::Number,
            f64::from(state.mouse.as_ref()?.button).to_bits(),
        ),
        "buttons" => Output::new(Kind::Integer, state.mouse.as_ref()?.buttons.into()),
        "ctrlKey" => Output::boolean(state.mouse.as_ref()?.ctrl_key),
        "shiftKey" => Output::boolean(state.mouse.as_ref()?.shift_key),
        "altKey" => Output::boolean(state.mouse.as_ref()?.alt_key),
        "metaKey" => Output::boolean(state.mouse.as_ref()?.meta_key),
        "getModifierState" => Output::boolean(
            state
                .mouse
                .as_ref()?
                .modifier_state(&String::from_utf16_lossy(text)),
        ),
        "pointerId" => Output::new(
            Kind::Number,
            f64::from(state.pointer.as_ref()?.pointer_id).to_bits(),
        ),
        "width" => Output::new(Kind::Number, state.pointer.as_ref()?.width.to_bits()),
        "height" => Output::new(Kind::Number, state.pointer.as_ref()?.height.to_bits()),
        "pressure" => Output::new(
            Kind::Number,
            f64::from(state.pointer.as_ref()?.pressure).to_bits(),
        ),
        "tangentialPressure" => Output::new(
            Kind::Number,
            f64::from(state.pointer.as_ref()?.tangential_pressure).to_bits(),
        ),
        "tiltX" => Output::new(
            Kind::Number,
            f64::from(state.pointer.as_ref()?.tilt_x).to_bits(),
        ),
        "tiltY" => Output::new(
            Kind::Number,
            f64::from(state.pointer.as_ref()?.tilt_y).to_bits(),
        ),
        "twist" => Output::new(
            Kind::Number,
            f64::from(state.pointer.as_ref()?.twist).to_bits(),
        ),
        "isPrimary" => Output::boolean(state.pointer.as_ref()?.is_primary),
        "submitter" => Output::new(Kind::Reference, state.submitter),
        "message" => Output::slice(Kind::Text, &state.error.as_ref()?.message),
        "filename" => Output::slice(Kind::Text, &state.error.as_ref()?.filename),
        "lineno" => Output::new(Kind::Integer, state.error.as_ref()?.lineno.into()),
        "colno" => Output::new(Kind::Integer, state.error.as_ref()?.colno.into()),
        "timeStamp" => Output::new(Kind::Number, state.time_stamp.to_bits()),
        "lengthComputable" => Output::boolean(state.progress.as_ref()?.computable),
        "loaded" => Output::new(Kind::Number, state.progress.as_ref()?.loaded.to_bits()),
        "total" => Output::new(Kind::Number, state.progress.as_ref()?.total.to_bits()),
        "type" => Output::slice(Kind::Text, &state.kind),
        "target" | "srcElement" => Output::new(Kind::Reference, state.target),
        "currentTarget" => Output::new(Kind::Reference, state.current_target),
        "composedPath" => {
            let path = session
                .effects
                .dispatches
                .get(&receiver)
                .map(Dispatch::composed_path)
                .unwrap_or_default();
            session.effects.composed_path_buf = path;
            Output::new(Kind::Sequence, receiver)
        }
        "eventPhase" => Output::new(Kind::Integer, state.phase.into()),
        "bubbles" => Output::boolean(state.bubbles),
        "cancelable" => Output::boolean(state.cancelable),
        "composed" => Output::boolean(state.composed),
        "isTrusted" => Output::boolean(state.trusted),
        "defaultPrevented" => Output::boolean(state.default_prevented),
        "returnValue" => Output::boolean(!state.default_prevented),
        "cancelBubble" => Output::boolean(state.stopped),
        "preventDefault" => {
            events::prevent_default(event);
            Output::default()
        }
        "stopPropagation" | "stopImmediatePropagation" => {
            events::stop(event, key == "stopImmediatePropagation");
            Output::default()
        }
        _ => return None,
    })
}

fn dispatch_log_level(kind: &[u16]) -> u8 {
    if [
        "progress",
        "mousemove",
        "pointermove",
        "touchmove",
        "wheel",
        "scroll",
    ]
    .iter()
    .any(|name| kind.iter().copied().eq(name.encode_utf16()))
    {
        0
    } else {
        1
    }
}

fn dispatch(session: &mut Session, receiver: u64, event: u64, source: Source) -> Option<Output> {
    let reporter = Reporter::for_session(session);
    let composed = session
        .objects
        .get(&event)
        .and_then(events::state)
        .is_some_and(|e| e.composed);
    let (entries, clear_targets) = session.build_event_path(receiver, composed)?;
    let window_document = session.window_document(entries.last()?.invocation_target);
    let is_node = session.is_node(receiver);
    let dispatch = Dispatch::begin_entries(
        entries,
        clear_targets,
        session.objects.get_mut(&event)?,
        is_node,
        source,
        window_document,
    )?;
    if let Some(state) = session.objects.get(&event).and_then(events::state) {
        runtime_log!(reporter, 0, "event.dispatch.started", {"event":event,"target":receiver,"event_type":String::from_utf16_lossy(&state.kind),"bubbles":state.bubbles,"cancelable":state.cancelable,"path_length":dispatch.path().len()});
    }
    session.effects.dispatches.insert(event, dispatch);
    Some(Output::new(Kind::Associate, event))
}

fn build_formdata_event_commands(
    session: &mut Session,
    form_handle: u64,
    submitter_handle: u64,
) -> Option<Vec<signals::Command>> {
    let form_node = session.services.node_id(form_handle)?;
    let entries = session
        .services
        .form_data_entries(
            form_handle,
            (submitter_handle != 0).then_some(submitter_handle),
        )
        .ok()?;
    let fd = pyv8c_web::http::form_data::FormData::from_entries(entries);
    let fd_brand = *session.plan.classes.get("FormData")?;
    let fd_id = session.insert(fd.object());
    let fde_brand = *session.plan.classes.get("FormDataEvent")?;
    let fde_obj = events::event_with_interface(
        "FormDataEvent",
        Some("Event"),
        &"formdata".encode_utf16().collect::<Vec<_>>(),
        true,
        false,
        false,
    );
    let fde_id = session.insert(fde_obj);
    let cont = session
        .effects
        .alloc_cont(Continuation::ClearConstructingForm(form_node));
    session.effects.constructing_form.insert(form_node);
    Some(vec![
        signals::create_cmd(fd_brand, fd_id),
        signals::create_cmd(fde_brand, fde_id),
        signals::store_object_cmd(fd_brand, fde_id, fd_id),
        signals::dispatch_event_cmd(form_handle, fde_id),
        signals::continue_cmd(cont),
    ])
}

#[unsafe(no_mangle)]
extern "C" fn bindings_effect_continue(
    session: &mut Session,
    token: u64,
    accepted: bool,
    out: *mut Output,
) -> bool {
    reply(out, || {
        let cont = session.effects.continuations.remove(&token)?;
        match cont {
            Continuation::ClearConstructingForm(form_node) => {
                session.effects.constructing_form.remove(&form_node);
                Some(Output::default())
            }
            Continuation::RequestSubmit {
                form_handle,
                submitter_handle,
            } => {
                if !accepted {
                    return Some(Output::default());
                }
                let cmds = build_formdata_event_commands(session, form_handle, submitter_handle)?;
                Some(session.effects.signals.store_commands(cmds))
            }
            Continuation::Click {
                node,
                handle,
                saved,
                was_toggle,
                trusted,
            } => {
                session.effects.clicking.remove(&node);
                if !accepted {
                    if let Some(s) = saved {
                        session.services.tree.revert_check_state(node, s);
                    }
                    return Some(Output::default());
                }
                let mut cmds = Vec::new();
                session.services.clear_links();
                if was_toggle {
                    let ev_brand = *session.plan.classes.get("Event")?;
                    let inp_ev = events::event(
                        &"input".encode_utf16().collect::<Vec<_>>(),
                        true,
                        false,
                        true,
                        false,
                    );
                    let inp_id = session.insert(inp_ev);
                    let chg_ev = events::event(
                        &"change".encode_utf16().collect::<Vec<_>>(),
                        true,
                        false,
                        false,
                        false,
                    );
                    let chg_id = session.insert(chg_ev);
                    cmds.push(signals::create_cmd(ev_brand, inp_id));
                    cmds.push(signals::dispatch_event_cmd(handle, inp_id));
                    cmds.push(signals::create_cmd(ev_brand, chg_id));
                    cmds.push(signals::dispatch_event_cmd(handle, chg_id));
                } else {
                    let act_target = if session
                        .services
                        .tree
                        .label_associated_control(node)
                        .is_some()
                        || session.services.tree.button_is_submit(node)
                        || session.services.tree.button_is_reset(node)
                    {
                        Some((node, handle))
                    } else {
                        let mut found = None;
                        for anc in session
                            .services
                            .tree
                            .shadow_including_ancestors(node)
                            .into_iter()
                            .skip(1)
                        {
                            if session.services.tree.is_disabled_control(anc)
                                && session.services.tree.is_html_tag(anc, "button")
                            {
                                break;
                            }
                            if session
                                .services
                                .tree
                                .label_associated_control(anc)
                                .is_some()
                                || session.services.tree.button_is_submit(anc)
                                || session.services.tree.button_is_reset(anc)
                            {
                                if !session.services.tree.is_disabled_control(anc)
                                    && let Some(anc_h) = session.expose_node_handle(anc)
                                {
                                    found = Some((anc, anc_h));
                                }
                                break;
                            }
                        }
                        found
                    };
                    if let Some((act_node, act_handle)) = act_target {
                        if let Some(ctrl) = session.services.tree.label_associated_control(act_node)
                        {
                            if !session.services.tree.is_disabled_control(ctrl)
                                && session.effects.clicking.insert(ctrl)
                                && let Some(ctrl_handle) = session.expose_node_handle(ctrl)
                            {
                                let ctrl_saved = session.services.tree.snapshot_check_state(ctrl);
                                let ctrl_toggle = session.services.tree.pre_activate_toggle(ctrl);
                                let ev_brand = *session
                                    .plan
                                    .classes
                                    .get("PointerEvent")
                                    .or_else(|| session.plan.classes.get("Event"))?;
                                let mut ev = events::pointer_event(
                                    &"click".encode_utf16().collect::<Vec<_>>(),
                                    true,
                                    true,
                                    true,
                                    events::UiInfo::default(),
                                    events::MouseInfo::default(),
                                    events::PointerInfo {
                                        width: 1.0,
                                        height: 1.0,
                                        ..Default::default()
                                    },
                                    0,
                                );
                                if let Some(state) = events::state_mut(&mut ev) {
                                    state.trusted = trusted;
                                    state.synthetic_click = !trusted;
                                }
                                let ev_id = session.insert(ev);
                                let next_cont = session.effects.click_cont(
                                    ctrl,
                                    ctrl_handle,
                                    ctrl_saved,
                                    ctrl_toggle,
                                    trusted,
                                );
                                cmds.push(signals::create_cmd(ev_brand, ev_id));
                                cmds.push(signals::dispatch_event_cmd(ctrl_handle, ev_id));
                                cmds.push(signals::continue_cmd(next_cont));
                            }
                        } else if session.services.tree.button_is_submit(act_node)
                            && let Some(form_node) =
                                session.services.tree.control_form_owner(act_node)
                            && session.services.tree.connected(form_node)
                            && let Some(form_handle) = session.expose_node_handle(form_node)
                        {
                            let valid = session
                                .services
                                .tree
                                .form_no_validate(form_node, Some(act_node))
                                || session.services.tree.invalid_controls(form_node).is_empty();
                            if valid {
                                let sub_brand = *session.plan.classes.get("SubmitEvent")?;
                                let mut sub_ev = events::event_with_interface(
                                    "SubmitEvent",
                                    Some("Event"),
                                    &"submit".encode_utf16().collect::<Vec<_>>(),
                                    true,
                                    true,
                                    false,
                                );
                                if let Some(ev) = events::state_mut(&mut sub_ev) {
                                    ev.submitter = act_handle;
                                }
                                let ev_id = session.insert(sub_ev);
                                let next_cont =
                                    session.effects.alloc_cont(Continuation::RequestSubmit {
                                        form_handle,
                                        submitter_handle: act_handle,
                                    });
                                cmds.push(signals::create_cmd(sub_brand, ev_id));
                                cmds.push(signals::dispatch_event_cmd(form_handle, ev_id));
                                cmds.push(signals::continue_cmd(next_cont));
                            } else {
                                let ev_brand = *session.plan.classes.get("Event")?;
                                for inv in session.services.tree.invalid_controls(form_node) {
                                    if let Some(inv_h) = session.expose_node_handle(inv) {
                                        let ev = events::event(
                                            &"invalid".encode_utf16().collect::<Vec<_>>(),
                                            false,
                                            true,
                                            false,
                                            false,
                                        );
                                        let ev_id = session.insert(ev);
                                        cmds.push(signals::create_cmd(ev_brand, ev_id));
                                        cmds.push(signals::dispatch_event_cmd(inv_h, ev_id));
                                    }
                                }
                            }
                        } else if session.services.tree.button_is_reset(act_node)
                            && let Some(form_node) =
                                session.services.tree.control_form_owner(act_node)
                            && let Some(form_handle) = session.expose_node_handle(form_node)
                        {
                            cmds.push(signals::dispatch_name_cmd(form_handle, c"reset".as_ptr()));
                        }
                    }
                }
                if cmds.is_empty() {
                    Some(Output::default())
                } else {
                    session.queue_data_links();
                    Some(session.effects.signals.store_commands(cmds))
                }
            }
            Continuation::Input(step) => crate::input::continue_step(session, step, accepted),
        }
    })
}

pub(crate) fn queue_formdata_event(session: &mut Session, form_handle: u64, fd_handle: u64) {
    let Some(form_node) = session.services.node_id(form_handle) else {
        return;
    };
    let Some(&fde_brand) = session.plan.classes.get("FormDataEvent") else {
        return;
    };
    let Some(&fd_brand) = session.plan.classes.get("FormData") else {
        return;
    };
    let fde_obj = events::event_with_interface(
        "FormDataEvent",
        Some("Event"),
        &"formdata".encode_utf16().collect::<Vec<_>>(),
        true,
        false,
        false,
    );
    let fde_id = session.insert(fde_obj);
    let cont = session
        .effects
        .alloc_cont(Continuation::ClearConstructingForm(form_node));
    session.effects.constructing_form.insert(form_node);
    session.effects.signals.queue_related_commands(
        fd_handle,
        vec![
            signals::create_cmd(fde_brand, fde_id),
            signals::store_object_cmd(fd_brand, fde_id, fd_handle),
            signals::dispatch_event_cmd(form_handle, fde_id),
            signals::continue_cmd(cont),
        ],
    );
}

#[unsafe(no_mangle)]
extern "C" fn bindings_begin_external_event(
    session: &mut Session,
    target: u64,
    event: u64,
    out: *mut Output,
) -> bool {
    reply(out, || {
        let is_synthetic = session
            .objects
            .get(&event)
            .and_then(events::state)
            .is_some_and(|e| e.synthetic_click);
        dispatch(
            session,
            target,
            event,
            if is_synthetic {
                Source::Synthetic
            } else {
                Source::Host
            },
        )
    })
}

// The path slice belongs to the active dispatch and remains stable through
// listener reentry. Links are only requested before the first V8 callback.
#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_event_path(
    session: &Session,
    event: u64,
    handles: &mut *const u64,
    count: &mut usize,
    links: *mut crate::service::Output,
) -> bool {
    if links.is_null() {
        *handles = session.effects.composed_path_buf.as_ptr();
        *count = session.effects.composed_path_buf.len();
        return true;
    }
    let Some(dispatch) = session.effects.dispatches.get(&event) else {
        *handles = std::ptr::null();
        *count = 0;
        return false;
    };
    *handles = dispatch.path().as_ptr();
    *count = dispatch.path().len();
    if let Some(out) = unsafe { links.as_mut() } {
        session.export_links(out);
    }
    true
}

#[unsafe(no_mangle)]
extern "C" fn bindings_handler_result(session: &mut Session, event: u64, returned_false: bool) {
    if returned_false && let Some(event) = session.objects.get_mut(&event) {
        events::prevent_default(event);
    }
}

fn resume(session: &mut Session, receiver: u64, argument: u64, cancel: bool) -> Option<Output> {
    let reporter = Reporter::for_session(session);
    let calls = &mut session.effects.dispatches;
    let dispatch = calls.get_mut(&argument)?;
    if dispatch.path()[0] != receiver {
        return None;
    }
    if !cancel {
        loop {
            let index = dispatch.index();
            let current = dispatch.path()[index];
            let [target, event] = session.objects.get_disjoint_mut([&current, &argument]);
            let target = target?;
            let event = event?;
            match dispatch.next(target, event)? {
                Step::Invoke {
                    callback,
                    release,
                    checkpoint,
                    handler,
                    detached,
                } => {
                    runtime_log!(reporter, 0, "event.listener.invoke", {"event":argument,"target":current,"callback":callback,"path_index":index,"phase":events::state(event).map(|e|e.phase),"once_released":release});
                    if detached != 0 {
                        session.effects.signals.unwatch(current, detached);
                    }
                    return Some(Output {
                        kind: Kind::Invoke,
                        refresh: session.effects.signals.changed(target, current),
                        handler,
                        related: detached,
                        value: callback,
                        release,
                        checkpoint,
                        length: index,
                        ..Default::default()
                    });
                }
                Step::Advance => continue,
                Step::Done => break,
            }
        }
    }
    let event = session.objects.get_mut(&argument)?;
    let result = calls.remove(&argument)?.finish(event);
    if let Some(state) = events::state(event) {
        let level = dispatch_log_level(&state.kind);
        runtime_log!(reporter, level, "event.dispatch.finished", {"event":argument,"target":receiver,"event_type":String::from_utf16_lossy(&state.kind),"interrupted":cancel,"default_prevented":state.default_prevented});
    }
    if let Some(form_handle) = session.effects.pending_resets.remove(&argument) {
        if let Some(form_node) = session.services.node_id(form_handle) {
            session.effects.resetting.remove(&form_node);
            if !cancel && result {
                session.services.reset_form(form_node);
            }
        }
        return Some(Output::boolean(true));
    }
    Some(Output::boolean(result))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_lifecycle(
    session: *mut Session,
    target: u64,
    name: *const std::ffi::c_char,
    bubbles: bool,
    out: *mut Output,
) -> bool {
    reply(out, || {
        let session = unsafe { session.as_mut() }?;
        if name.is_null() {
            return None;
        }
        let name = unsafe { std::ffi::CStr::from_ptr(name) }.to_str().ok()?;
        let cancelable = name == "reset";
        let mut event = events::event(
            &name.encode_utf16().collect::<Vec<_>>(),
            bubbles || cancelable,
            cancelable,
            false,
            false,
        );
        if name != "readystatechange"
            && let Some((loaded, total)) = crate::data::xhr::progress(session, target)
        {
            event = events::progress(
                event,
                events::Progress {
                    computable: total.is_some(),
                    loaded: loaded as f64,
                    total: total.unwrap_or_default() as f64,
                },
            );
        }
        let interface = *session.plan.classes.get(event.interface())?;
        let id = session.insert(event);
        if cancelable {
            session.effects.pending_resets.insert(id, target);
        }
        let Some(mut result) = dispatch(session, target, id, Source::Host) else {
            session.objects.remove(&id);
            if let Some(form_handle) = session.effects.pending_resets.remove(&id)
                && let Some(form_node) = session.services.node_id(form_handle)
            {
                session.effects.resetting.remove(&form_node);
            }
            return None;
        };
        result.length = interface as usize;
        Some(result)
    })
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_global(session: *mut Session, realm: u32) -> u64 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(session) = (unsafe { session.as_mut() }) else {
            return 0;
        };
        if !session.timelines.contains_key(&realm) {
            return 0;
        }
        let brand = if session.messages.worker().is_some() {
            "DedicatedWorkerGlobalScope"
        } else {
            "EventTarget"
        };
        let handle = session.insert(events::target_for(brand));
        session.messages.open(realm, handle);
        handle
    }))
    .unwrap_or(0)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_effect(
    session: *mut Session,
    slot: u32,
    args: *const Args,
    out: *mut Output,
) -> bool {
    reply(out, || {
        let args = unsafe { args.as_ref() }?;
        let text = if args.length == 0 {
            &[]
        } else if args.text.is_null() || args.length > i32::MAX as usize {
            return None;
        } else {
            unsafe { slice::from_raw_parts(args.text, args.length) }
        };
        let values = if args.count == 0 {
            &[][..]
        } else if args.values.is_null() {
            return None;
        } else {
            unsafe { slice::from_raw_parts(args.values, args.count) }
        };
        begin(unsafe { session.as_mut() }?, slot, args, text, values)
    })
}
#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_resume(
    session: *mut Session,
    receiver: u64,
    argument: u64,
    cancel: bool,
    out: *mut Output,
) -> bool {
    reply(out, || {
        resume(unsafe { session.as_mut() }?, receiver, argument, cancel)
    })
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_script_error(
    session: *mut Session,
    realm: u32,
    message: *const u16,
    message_len: usize,
    filename: *const u16,
    filename_len: usize,
    lineno: u32,
    colno: u32,
    brand: *mut u32,
    handle: *mut u64,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(session) = (unsafe { session.as_mut() }) else {
            return false;
        };
        if brand.is_null()
            || handle.is_null()
            || (message_len != 0 && message.is_null())
            || (filename_len != 0 && filename.is_null())
        {
            return false;
        }
        let Some(&class_id) = session.plan.classes.get("ErrorEvent") else {
            return false;
        };
        let time_stamp = session
            .timelines
            .get(&realm)
            .and_then(|t| t.clock.read("now"))
            .unwrap_or(0.0);
        let msg = if message_len == 0 {
            Vec::new()
        } else {
            unsafe { slice::from_raw_parts(message, message_len) }.to_vec()
        };
        let file = if filename_len == 0 {
            Vec::new()
        } else {
            unsafe { slice::from_raw_parts(filename, filename_len) }.to_vec()
        };
        let kind: Vec<u16> = "error".encode_utf16().collect();
        let event = events::error_event(
            &kind,
            false,
            true,
            false,
            time_stamp,
            events::ErrorInfo {
                message: msg,
                filename: file,
                lineno,
                colno,
            },
        );
        let id = session.insert(event);
        unsafe {
            *brand = class_id;
            *handle = id;
        }
        true
    }))
    .unwrap_or(false)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_error_details(
    session: *const Session,
    event: u64,
    message: *mut *const u16,
    message_len: *mut usize,
    filename: *mut *const u16,
    filename_len: *mut usize,
    lineno: *mut u32,
    colno: *mut u32,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(session) = (unsafe { session.as_ref() }) else {
            return false;
        };
        let Some(info) = session
            .objects
            .get(&event)
            .and_then(events::state)
            .and_then(|s| s.error.as_ref())
        else {
            return false;
        };
        unsafe {
            *message = info.message.as_ptr();
            *message_len = info.message.len();
            *filename = info.filename.as_ptr();
            *filename_len = info.filename.len();
            *lineno = info.lineno;
            *colno = info.colno;
        }
        true
    }))
    .unwrap_or(false)
}
