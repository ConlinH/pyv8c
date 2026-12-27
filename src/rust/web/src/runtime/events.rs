//! Freeze the event path once, then sample listeners per target and phase.
//! JS runs between steps with no borrow of the dispatch, event or tree.
use crate::object::Object;
use std::collections::BTreeMap;

#[derive(Default)]
struct Target {
    last: u64,
    listeners: BTreeMap<u64, (Vec<u16>, Listener)>,
}

#[derive(Clone, Copy)]
pub struct Listener {
    pub callback: u64,
    pub capture: bool,
    pub once: bool,
    pub passive: bool,
    pub handler: bool,
    pub signal: u64,
}

pub struct Progress {
    pub computable: bool,
    pub loaded: f64,
    pub total: f64,
}

#[derive(Clone)]
pub struct ErrorInfo {
    pub message: Vec<u16>,
    pub filename: Vec<u16>,
    pub lineno: u32,
    pub colno: u32,
}

#[derive(Clone, Copy, Default)]
pub struct UiInfo {
    pub view: u64,
    pub detail: i32,
    pub which: u32,
}

#[derive(Clone, Copy, Default)]
pub struct MouseInfo {
    pub client_x: f64,
    pub client_y: f64,
    pub screen_x: f64,
    pub screen_y: f64,
    pub page_x: f64,
    pub page_y: f64,
    pub offset_x: f64,
    pub offset_y: f64,
    pub movement_x: i32,
    pub movement_y: i32,
    pub button: i16,
    pub buttons: u16,
    pub ctrl_key: bool,
    pub shift_key: bool,
    pub alt_key: bool,
    pub meta_key: bool,
}

impl MouseInfo {
    pub fn modifier_state(&self, key: &str) -> bool {
        match key {
            "Alt" => self.alt_key,
            "Control" => self.ctrl_key,
            "Meta" => self.meta_key,
            "Shift" => self.shift_key,
            _ => false,
        }
    }
}

#[derive(Clone, Default)]
pub struct PointerInfo {
    pub pointer_id: i32,
    pub width: f64,
    pub height: f64,
    pub pressure: f32,
    pub tangential_pressure: f32,
    pub tilt_x: i32,
    pub tilt_y: i32,
    pub twist: i32,
    pub pointer_type: String,
    pub is_primary: bool,
}

pub struct Event {
    pub progress: Option<Progress>,
    pub error: Option<ErrorInfo>,
    pub ui: Option<UiInfo>,
    pub mouse: Option<MouseInfo>,
    pub pointer: Option<PointerInfo>,
    pub related_target: u64,
    pub synthetic_click: bool,
    pub time_stamp: f64,
    pub kind: Vec<u16>,
    pub bubbles: bool,
    pub cancelable: bool,
    pub composed: bool,
    pub default_prevented: bool,
    pub trusted: bool,
    pub target: u64,
    pub current_target: u64,
    pub submitter: u64,
    pub phase: u8,
    immediate: bool,
    pub stopped: bool,
    passive: bool,
}

/// The controller owns no V8 values. Its signal identity is session-scoped.
pub fn controller() -> Object {
    Object::new("AbortController", None, ())
}

pub fn target() -> Object {
    Object::new("EventTarget", None, Target::default())
}

pub fn target_for(interface: impl Into<std::borrow::Cow<'static, str>>) -> Object {
    Object::new(interface, Some("EventTarget"), Target::default())
}

pub fn event(
    kind: &[u16],
    bubbles: bool,
    cancelable: bool,
    composed: bool,
    custom: bool,
) -> Object {
    event_type(
        if custom { "CustomEvent" } else { "Event" },
        custom.then_some("Event"),
        kind,
        bubbles,
        cancelable,
        composed,
    )
}

pub fn event_with_interface(
    interface: &'static str,
    base: Option<&'static str>,
    kind: &[u16],
    bubbles: bool,
    cancelable: bool,
    composed: bool,
) -> Object {
    event_type(interface, base, kind, bubbles, cancelable, composed)
}

pub fn message_event(kind: &[u16]) -> Object {
    event_type("MessageEvent", Some("Event"), kind, false, false, false)
}

pub fn error_event(
    kind: &[u16],
    bubbles: bool,
    cancelable: bool,
    composed: bool,
    time_stamp: f64,
    info: ErrorInfo,
) -> Object {
    let mut obj = event_type(
        "ErrorEvent",
        Some("Event"),
        kind,
        bubbles,
        cancelable,
        composed,
    );
    if let Some(state) = obj.borrow::<Event>("Event") {
        state.time_stamp = time_stamp;
        state.error = Some(info);
    }
    obj
}

pub fn ui_event(
    kind: &[u16],
    bubbles: bool,
    cancelable: bool,
    composed: bool,
    ui: UiInfo,
) -> Object {
    let mut obj = event_type(
        "UIEvent",
        Some("Event"),
        kind,
        bubbles,
        cancelable,
        composed,
    );
    if let Some(state) = obj.borrow::<Event>("Event") {
        state.ui = Some(ui);
    }
    obj
}

pub fn focus_event(
    kind: &[u16],
    bubbles: bool,
    cancelable: bool,
    composed: bool,
    ui: UiInfo,
    related_target: u64,
) -> Object {
    let mut obj = event_type(
        "FocusEvent",
        Some("Event"),
        kind,
        bubbles,
        cancelable,
        composed,
    );
    if let Some(state) = obj.borrow::<Event>("Event") {
        state.ui = Some(ui);
        state.related_target = related_target;
    }
    obj
}

pub fn mouse_event(
    kind: &[u16],
    bubbles: bool,
    cancelable: bool,
    composed: bool,
    ui: UiInfo,
    mouse: MouseInfo,
    related_target: u64,
) -> Object {
    let mut obj = event_type(
        "MouseEvent",
        Some("Event"),
        kind,
        bubbles,
        cancelable,
        composed,
    );
    if let Some(state) = obj.borrow::<Event>("Event") {
        state.ui = Some(ui);
        state.mouse = Some(mouse);
        state.related_target = related_target;
    }
    obj
}

#[allow(clippy::too_many_arguments)]
pub fn pointer_event(
    kind: &[u16],
    bubbles: bool,
    cancelable: bool,
    composed: bool,
    ui: UiInfo,
    mouse: MouseInfo,
    pointer: PointerInfo,
    related_target: u64,
) -> Object {
    let mut obj = event_type(
        "PointerEvent",
        Some("Event"),
        kind,
        bubbles,
        cancelable,
        composed,
    );
    if let Some(state) = obj.borrow::<Event>("Event") {
        state.ui = Some(ui);
        state.mouse = Some(mouse);
        state.pointer = Some(pointer);
        state.related_target = related_target;
    }
    obj
}

pub fn set_time_stamp(event: &mut Object, time_stamp: f64) {
    if let Some(state) = event.borrow::<Event>("Event") {
        state.time_stamp = time_stamp;
    }
}

pub fn init_event(event: &mut Object, kind: &[u16], bubbles: bool, cancelable: bool) -> bool {
    let Some(state) = event.borrow::<Event>("Event") else {
        return false;
    };
    if state.current_target != 0 {
        return false;
    }
    state.kind = kind.into();
    state.bubbles = bubbles;
    state.cancelable = cancelable;
    state.target = 0;
    state.trusted = false;
    state.stopped = false;
    state.immediate = false;
    state.default_prevented = false;
    true
}

fn event_type(
    interface: &'static str,
    base: Option<&'static str>,
    kind: &[u16],
    bubbles: bool,
    cancelable: bool,
    composed: bool,
) -> Object {
    Object::new(
        interface,
        base,
        Event {
            progress: None,
            error: None,
            ui: None,
            mouse: None,
            pointer: None,
            related_target: 0,
            synthetic_click: false,
            time_stamp: 0.0,
            kind: kind.into(),
            bubbles,
            cancelable,
            composed,
            target: 0,
            current_target: 0,
            submitter: 0,
            phase: 0,
            default_prevented: false,
            trusted: false,
            immediate: false,
            stopped: false,
            passive: false,
        },
    )
}

pub fn progress(mut event: Object, values: Progress) -> Object {
    if let Some(state) = event.borrow::<Event>("Event") {
        state.progress = Some(values);
        event.interface = "ProgressEvent".into();
        event.base = Some("Event");
    }
    event
}

pub fn state(event: &Object) -> Option<&Event> {
    event.data.downcast_ref()
}

pub fn state_mut(event: &mut Object) -> Option<&mut Event> {
    event.borrow("Event")
}

pub fn add(target: &mut Object, kind: &[u16], listener: Listener) -> bool {
    let Some(data) = target.borrow::<Target>("EventTarget") else {
        return false;
    };
    if data.listeners.values().any(|(key, current)| {
        key == kind && current.callback == listener.callback && current.capture == listener.capture
    }) {
        return false;
    }
    let Some(id) = data.last.checked_add(1) else {
        return false;
    };
    data.last = id;
    data.listeners.insert(id, (kind.into(), listener));
    true
}

/// Handler attributes occupy one distinct listener position, independent of
/// addEventListener even when the same JavaScript function is used for both.
pub fn handler(target: &Object, kind: &[u16]) -> Option<u64> {
    target
        .data
        .downcast_ref::<Target>()?
        .listeners
        .values()
        .find_map(|(name, l)| (name == kind && l.handler).then_some(l.callback))
}

pub fn remove(target: &mut Object, kind: &[u16], callback: u64, capture: bool) -> Option<Listener> {
    let data = target.borrow::<Target>("EventTarget")?;
    let id = data.listeners.iter().find_map(|(&id, (key, current))| {
        (key == kind && current.callback == callback && current.capture == capture).then_some(id)
    });
    data.listeners.remove(&id?).map(|(_, entry)| entry)
}

pub fn has_abort_listener(target: &Object) -> bool {
    target.data.downcast_ref::<Target>().is_some_and(|data| {
        data.listeners
            .values()
            .any(|(name, _)| name.iter().copied().eq("abort".encode_utf16()))
    })
}

pub fn observes(target: &Object, signal: u64) -> bool {
    target.data.downcast_ref::<Target>().is_some_and(|data| {
        data.listeners
            .values()
            .any(|(_, entry)| entry.signal == signal)
    })
}

/// Removing one registration need not release a callback used by another.
pub fn detach(target: &mut Object, signal: u64) -> Vec<u64> {
    let Some(data) = target.borrow::<Target>("EventTarget") else {
        return vec![];
    };
    let mut ids = std::collections::BTreeSet::new();
    data.listeners.retain(|_, (_, entry)| {
        if entry.signal != signal {
            return true;
        }
        ids.insert(entry.callback);
        false
    });
    for (_, entry) in data.listeners.values() {
        ids.remove(&entry.callback);
    }
    ids.into_iter().collect()
}

pub fn retained(target: &Object, callback: u64) -> bool {
    target.data.downcast_ref::<Target>().is_some_and(|data| {
        data.listeners
            .values()
            .any(|(_, entry)| entry.callback == callback)
    })
}

pub fn prevent_default(event: &mut Object) {
    if let Some(event) = event.borrow::<Event>("Event") {
        event.default_prevented |= event.cancelable && !event.passive;
    }
}

pub fn stop(event: &mut Object, immediate: bool) {
    if let Some(event) = event.borrow::<Event>("Event") {
        event.stopped = true;
        event.immediate |= immediate;
    }
}

enum Pass {
    // Blink's EventTarget::DispatchEventInternal invokes the target's listeners
    // in registration order. A Node takes two passes even when disconnected.
    Standalone,
    Capture,
    Bubble,
}

#[derive(Clone, Copy, Debug)]
pub struct PathEntry {
    pub invocation_target: u64,
    pub shadow_adjusted_target: u64,
    pub invocation_target_in_shadow_tree: bool,
    pub root_of_closed_tree: bool,
    pub slot_in_closed_tree: bool,
}

pub struct Dispatch {
    entries: Vec<PathEntry>,
    invocation_targets: Vec<u64>,
    clear_targets: bool,
    source: Source,
    index: usize,
    pass: Pass,
    after: u64,
    limit: Option<u64>,
}

#[derive(Clone, Copy)]
pub enum Source {
    Script,
    Host,
    Synthetic,
}

pub enum Step {
    Invoke {
        callback: u64,
        release: bool,
        checkpoint: bool,
        handler: u8,
        detached: u64,
    },
    Advance,
    Done,
}

impl Dispatch {
    /// The path runs from the receiver to its root. When the root is a
    /// browsing Window, window_document identifies the associated document.
    pub fn begin(
        path: Vec<u64>,
        event: &mut Object,
        node: bool,
        source: Source,
        window_document: Option<u64>,
    ) -> Option<Self> {
        let target = *path.first()?;
        let entries = path
            .into_iter()
            .map(|id| PathEntry {
                invocation_target: id,
                shadow_adjusted_target: target,
                invocation_target_in_shadow_tree: false,
                root_of_closed_tree: false,
                slot_in_closed_tree: false,
            })
            .collect();
        Self::begin_entries(entries, false, event, node, source, window_document)
    }

    pub fn begin_entries(
        mut entries: Vec<PathEntry>,
        clear_targets: bool,
        event: &mut Object,
        node: bool,
        source: Source,
        window_document: Option<u64>,
    ) -> Option<Self> {
        let first = entries.first_mut()?;
        let event = event.borrow::<Event>("Event")?;
        if event.current_target != 0 {
            return None;
        }
        let load = event.kind.iter().copied().eq("load".encode_utf16());
        // Node load events stop at their Document. The Window's own native
        // load uses the legacy target override but is dispatched on Window.
        let trusted = matches!(source, Source::Host);
        // Retargeting during delivery and finish reads the frozen path too.
        if trusted
            && !node
            && load
            && let Some(document) = window_document
        {
            first.shadow_adjusted_target = document;
        }
        event.target = first.shadow_adjusted_target;
        event.current_target = first.invocation_target;
        if node && load && window_document.is_some() && entries.len() > 1 {
            entries.pop();
        }
        event.trusted = trusted;
        let invocation_targets = entries.iter().map(|e| e.invocation_target).collect();
        Some(Self {
            source,
            index: entries.len() - 1,
            clear_targets,
            entries,
            invocation_targets,
            pass: if node {
                Pass::Capture
            } else {
                Pass::Standalone
            },
            after: 0,
            limit: None,
        })
    }

    pub fn path(&self) -> &[u64] {
        &self.invocation_targets
    }

    pub fn index(&self) -> usize {
        self.index
    }

    /// WHATWG DOM §2.9 Event.prototype.composedPath().
    pub fn composed_path(&self) -> Vec<u64> {
        if self.entries.is_empty() {
            return vec![];
        }
        let current_target = self.entries[self.index];
        let mut out = Vec::with_capacity(self.entries.len());
        let mut prefix = Vec::new();
        let mut current_hidden_level: i32 = 0;
        let mut max_hidden_level: i32 = 0;
        // Walk towards index 0 (descendants in path).
        for i in (0..self.index).rev() {
            let entry = self.entries[i];
            if entry.root_of_closed_tree {
                current_hidden_level += 1;
            }
            if current_hidden_level <= max_hidden_level {
                prefix.push(entry.invocation_target);
            }
            if entry.slot_in_closed_tree {
                current_hidden_level -= 1;
                if current_hidden_level < max_hidden_level {
                    max_hidden_level = current_hidden_level;
                }
            }
        }
        prefix.reverse();
        out.extend(prefix);
        out.push(current_target.invocation_target);
        current_hidden_level = 0;
        max_hidden_level = 0;
        // Walk towards root (ancestors in path).
        for entry in &self.entries[self.index + 1..] {
            if entry.slot_in_closed_tree {
                current_hidden_level += 1;
            }
            if current_hidden_level <= max_hidden_level {
                out.push(entry.invocation_target);
            }
            if entry.root_of_closed_tree {
                current_hidden_level -= 1;
                if current_hidden_level < max_hidden_level {
                    max_hidden_level = current_hidden_level;
                }
            }
        }
        out
    }

    pub fn next(&mut self, target: &mut Object, event: &mut Object) -> Option<Step> {
        let is_global_error_target = matches!(
            target.interface(),
            "Window" | "WorkerGlobalScope" | "DedicatedWorkerGlobalScope" | "EventTarget"
        );
        let entry = self.entries[self.index];
        let at_target = matches!(self.pass, Pass::Standalone)
            || entry.invocation_target == entry.shadow_adjusted_target;
        let event = event.borrow::<Event>("Event")?;
        let target = target.borrow::<Target>("EventTarget")?;
        if event.immediate || (self.limit.is_none() && event.stopped) {
            return Some(Step::Done);
        }
        // In bubble pass, skip non-at-target entries when the event doesn't bubble.
        if matches!(self.pass, Pass::Bubble) && !event.bubbles && !at_target {
            if self.index + 1 < self.entries.len()
                && self.entries[self.index + 1..]
                    .iter()
                    .any(|e| e.invocation_target == e.shadow_adjusted_target)
            {
                self.index += 1;
                self.limit = None;
                self.after = 0;
                return Some(Step::Advance);
            }
            return Some(Step::Done);
        }

        // Removals take effect immediately. New registrations wait until a
        // later pass, including a target's second pass during this dispatch.
        let limit = *self.limit.get_or_insert(target.last);
        if self.after < limit
            && let Some((&id, (_, listener_entry))) = target
                .listeners
                .range(self.after + 1..=limit)
                .find(|(_, (kind, listener))| {
                    kind == &event.kind
                        && match self.pass {
                            Pass::Standalone => true,
                            Pass::Capture => listener.capture,
                            Pass::Bubble => !listener.capture,
                        }
                })
        {
            let listener_entry = *listener_entry;
            self.after = id;
            event.target = entry.shadow_adjusted_target;
            event.current_target = entry.invocation_target;
            event.phase = if at_target {
                2
            } else if matches!(self.pass, Pass::Capture) {
                1
            } else {
                3
            };
            event.passive = listener_entry.passive;
            if listener_entry.once {
                target.listeners.remove(&id);
            }
            return Some(Step::Invoke {
                callback: listener_entry.callback,
                handler: if !listener_entry.handler {
                    0
                } else if is_global_error_target
                    && matches!(self.pass, Pass::Standalone)
                    && event.error.is_some()
                    && event.kind.iter().copied().eq("error".encode_utf16())
                {
                    2
                } else {
                    1
                },
                detached: if listener_entry.once
                    && listener_entry.signal != 0
                    && !target
                        .listeners
                        .values()
                        .any(|(_, l)| l.signal == listener_entry.signal)
                {
                    listener_entry.signal
                } else {
                    0
                },
                // Script dispatchEvent retains its caller's JS stack. Only
                // a host invocation can return to an empty stack here.
                checkpoint: matches!(self.source, Source::Host),
                release: listener_entry.once
                    && !target
                        .listeners
                        .values()
                        .any(|(_, l)| l.callback == listener_entry.callback),
            });
        }

        if event.stopped {
            return Some(Step::Done);
        }
        match self.pass {
            Pass::Capture if self.index > 0 => self.index -= 1,
            Pass::Capture => self.pass = Pass::Bubble,
            Pass::Bubble
                if (event.bubbles
                    || self.entries[self.index + 1..]
                        .iter()
                        .any(|e| e.invocation_target == e.shadow_adjusted_target))
                    && self.index + 1 < self.entries.len() =>
            {
                self.index += 1
            }
            _ => return Some(Step::Done),
        }
        self.limit = None;
        self.after = 0;
        Some(Step::Advance)
    }

    pub fn finish(self, event: &mut Object) -> bool {
        let Some(event) = event.borrow::<Event>("Event") else {
            return false;
        };
        if self.clear_targets {
            event.target = 0;
        } else if let Some(last) = self.entries.last() {
            event.target = last.shadow_adjusted_target;
        }
        event.current_target = 0;
        event.phase = 0;
        event.immediate = false;
        event.stopped = false;
        event.passive = false;
        !event.default_prevented
    }
}
