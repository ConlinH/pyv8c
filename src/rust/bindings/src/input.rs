//! Owner-local pointer/mouse/focus input state machine and event sequencing.
//! Crosses into V8 only via ordered `EffectCommand` batches; stores node tokens,
//! never raw `NodeId`s or V8 handles, across JS reentry.
use crate::{
    call::Session,
    events::{
        self, Output,
        signals::{self, Command},
    },
};
use pyv8c_web::{
    events::{self as web_events, MouseInfo, PointerInfo, UiInfo},
    tree::NodeId,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    ffi::c_void,
    panic::{AssertUnwindSafe, catch_unwind},
    slice,
};

#[derive(Default)]
struct RealmInput {
    has_pos: bool,
    last_x: f64,
    last_y: f64,
    hover_tokens: Vec<u64>,
    last_target_token: Option<u64>,
    down_target_token: HashMap<i16, u64>,
    down_canceled: HashMap<i16, bool>,
}

#[derive(Default)]
pub(crate) struct State {
    realms: HashMap<u32, RealmInput>,
}

impl State {
    pub(crate) fn retire(&mut self, realm: u32) {
        self.realms.remove(&realm);
    }
}

#[derive(Clone, Copy)]
pub(crate) struct EventMeta {
    realm: u32,
    x: f64,
    y: f64,
    movement_x: i32,
    movement_y: i32,
    button: i16,
    buttons: u16,
    click_count: i32,
    modifiers: u8,
}

impl EventMeta {
    fn mouse_info(self, offset_x: f64, offset_y: f64) -> MouseInfo {
        MouseInfo {
            client_x: self.x,
            client_y: self.y,
            screen_x: self.x,
            screen_y: self.y,
            page_x: self.x,
            page_y: self.y,
            offset_x,
            offset_y,
            movement_x: self.movement_x,
            movement_y: self.movement_y,
            button: self.button,
            buttons: self.buttons,
            alt_key: self.modifiers & 1 != 0,
            ctrl_key: self.modifiers & 2 != 0,
            meta_key: self.modifiers & 4 != 0,
            shift_key: self.modifiers & 8 != 0,
        }
    }

    fn pointer_info(self, pressure: f32) -> PointerInfo {
        PointerInfo {
            pointer_id: 1,
            width: 1.0,
            height: 1.0,
            pressure,
            tangential_pressure: 0.0,
            tilt_x: 0,
            tilt_y: 0,
            twist: 0,
            pointer_type: "mouse".into(),
            is_primary: true,
        }
    }

    fn which(self) -> u32 {
        if self.button >= 0 {
            (i32::from(self.button) + 1) as u32
        } else {
            0
        }
    }
}

pub(crate) enum InputCont {
    PointerMove {
        meta: EventMeta,
        target_token: u64,
    },
    PointerDown {
        meta: EventMeta,
        target_token: u64,
    },
    MouseDown {
        meta: EventMeta,
        target_token: u64,
    },
    PointerUp {
        meta: EventMeta,
        up_token: Option<u64>,
        down_token: Option<u64>,
        canceled: bool,
    },
    MouseUp {
        meta: EventMeta,
        up_token: Option<u64>,
        down_token: Option<u64>,
    },
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Request {
    Position {
        selector: String,
        #[serde(default)]
        force: bool,
    },
    Move {
        x: f64,
        y: f64,
        #[serde(default)]
        buttons: u16,
        #[serde(default)]
        modifiers: u8,
        #[serde(default)]
        expected_token: Option<u64>,
        #[serde(default)]
        force: bool,
    },
    Down {
        x: f64,
        y: f64,
        button: i16,
        buttons: u16,
        #[serde(default = "default_click_count")]
        click_count: i32,
        #[serde(default)]
        modifiers: u8,
        #[serde(default)]
        expected_token: Option<u64>,
        #[serde(default)]
        force: bool,
    },
    Up {
        x: f64,
        y: f64,
        button: i16,
        buttons: u16,
        #[serde(default = "default_click_count")]
        click_count: i32,
        #[serde(default)]
        modifiers: u8,
        #[serde(default)]
        expected_token: Option<u64>,
        #[serde(default)]
        force: bool,
    },
}

fn default_click_count() -> i32 {
    1
}

#[derive(Serialize)]
struct Reply {
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    x: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    y: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    token: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

impl Reply {
    fn ok() -> Self {
        Self {
            status: "ok",
            x: None,
            y: None,
            token: None,
            reason: None,
        }
    }
    fn status(status: &'static str, reason: Option<String>) -> Self {
        Self {
            status,
            x: None,
            y: None,
            token: None,
            reason,
        }
    }
}

fn realm_doc(session: &Session, realm: u32) -> Option<(NodeId, u64)> {
    let (win_handle, doc_handle) = session.timelines.get(&realm)?.window?;
    let doc = session.services.node_id(doc_handle)?;
    Some((doc, win_handle))
}

fn time_stamp(session: &Session, realm: u32) -> f64 {
    session
        .timelines
        .get(&realm)
        .and_then(|t| t.clock.read("now"))
        .unwrap_or(0.0)
}

fn offsets(
    session: &mut Session,
    target: NodeId,
    viewport: Option<pyv8c_web::tree::style::Viewport>,
    x: f64,
    y: f64,
) -> (f64, f64) {
    if let Some(g) = session.services.tree.geometry(target, viewport) {
        (x - f64::from(g.x), y - f64::from(g.y))
    } else {
        (x, y)
    }
}

fn node_label(session: &Session, node: NodeId) -> String {
    let n = &session.services.tree[node];
    let mut s = n.name.to_ascii_lowercase();
    if let Some(id) = n.attr("id")
        && !id.is_empty()
    {
        s.push('#');
        s.push_str(id);
    }
    s
}

#[allow(clippy::too_many_arguments)]
fn push_pointer_event(
    session: &mut Session,
    cmds: &mut Vec<Command>,
    target: NodeId,
    related: Option<NodeId>,
    kind: &str,
    bubbles: bool,
    cancelable: bool,
    composed: bool,
    meta: EventMeta,
    pressure: f32,
    view: u64,
    ts: f64,
    viewport: Option<pyv8c_web::tree::style::Viewport>,
) -> Option<()> {
    let brand = *session
        .plan
        .classes
        .get("PointerEvent")
        .or_else(|| session.plan.classes.get("MouseEvent"))?;
    let target_handle = session.expose_node_handle(target)?;
    let related_handle = if let Some(r) = related {
        let rt = session.services.tree.retarget_node(r, target);
        session.expose_node_handle(rt)?
    } else {
        0
    };
    let (ox, oy) = offsets(session, target, viewport, meta.x, meta.y);
    let mut ev = web_events::pointer_event(
        &kind.encode_utf16().collect::<Vec<_>>(),
        bubbles,
        cancelable,
        composed,
        UiInfo {
            view,
            detail: meta.click_count,
            which: meta.which(),
        },
        meta.mouse_info(ox, oy),
        meta.pointer_info(pressure),
        related_handle,
    );
    web_events::set_time_stamp(&mut ev, ts);
    let ev_id = session.insert(ev);
    cmds.push(signals::create_cmd(brand, ev_id));
    cmds.push(signals::dispatch_event_cmd(target_handle, ev_id));
    Some(())
}

#[allow(clippy::too_many_arguments)]
fn push_mouse_event(
    session: &mut Session,
    cmds: &mut Vec<Command>,
    target: NodeId,
    related: Option<NodeId>,
    kind: &str,
    bubbles: bool,
    cancelable: bool,
    composed: bool,
    meta: EventMeta,
    detail: i32,
    view: u64,
    ts: f64,
    viewport: Option<pyv8c_web::tree::style::Viewport>,
) -> Option<()> {
    let brand = *session.plan.classes.get("MouseEvent")?;
    let target_handle = session.expose_node_handle(target)?;
    let related_handle = if let Some(r) = related {
        let rt = session.services.tree.retarget_node(r, target);
        session.expose_node_handle(rt)?
    } else {
        0
    };
    let (ox, oy) = offsets(session, target, viewport, meta.x, meta.y);
    let mut mouse = meta.mouse_info(ox, oy);
    let which = if matches!(
        kind,
        "mousemove" | "mouseover" | "mouseout" | "mouseenter" | "mouseleave"
    ) {
        mouse.button = 0;
        if meta.buttons & 1 != 0 {
            1
        } else if meta.buttons & 4 != 0 {
            2
        } else if meta.buttons & 2 != 0 {
            3
        } else {
            0
        }
    } else {
        meta.which()
    };
    let mut ev = web_events::mouse_event(
        &kind.encode_utf16().collect::<Vec<_>>(),
        bubbles,
        cancelable,
        composed,
        UiInfo {
            view,
            detail,
            which,
        },
        mouse,
        related_handle,
    );
    web_events::set_time_stamp(&mut ev, ts);
    let ev_id = session.insert(ev);
    cmds.push(signals::create_cmd(brand, ev_id));
    cmds.push(signals::dispatch_event_cmd(target_handle, ev_id));
    Some(())
}

#[allow(clippy::too_many_arguments)]
fn update_position_and_meta(
    session: &mut Session,
    realm: u32,
    x: f64,
    y: f64,
    button: i16,
    buttons: u16,
    click_count: i32,
    modifiers: u8,
) -> EventMeta {
    let st = session.input.realms.entry(realm).or_default();
    let (movement_x, movement_y) = if st.has_pos {
        (
            (x - st.last_x).round() as i32,
            (y - st.last_y).round() as i32,
        )
    } else {
        (0, 0)
    };
    st.has_pos = true;
    st.last_x = x;
    st.last_y = y;
    EventMeta {
        realm,
        x,
        y,
        movement_x,
        movement_y,
        button,
        buttons,
        click_count,
        modifiers,
    }
}

#[allow(clippy::too_many_arguments)]
fn push_hover_transition(
    session: &mut Session,
    cmds: &mut Vec<Command>,
    doc: NodeId,
    view: u64,
    ts: f64,
    viewport: Option<pyv8c_web::tree::style::Viewport>,
    target: Option<NodeId>,
    meta: EventMeta,
) -> Option<()> {
    let new_chain = target
        .map(|t| session.services.tree.shadow_including_ancestors(t))
        .unwrap_or_default();
    let (prev_target, prev_chain) = {
        let st = session.input.realms.entry(meta.realm).or_default();
        let pt = st
            .last_target_token
            .and_then(|tok| session.services.tree.node_from_token(doc, tok));
        let pc: Vec<NodeId> = st
            .hover_tokens
            .iter()
            .filter_map(|&tok| session.services.tree.node_from_token(doc, tok))
            .collect();
        (pt, pc)
    };
    session
        .services
        .tree
        .set_hover_nodes(doc, new_chain.clone());
    {
        let st = session.input.realms.entry(meta.realm).or_default();
        st.last_target_token = target.map(|t| session.services.tree.node_token(t));
        st.hover_tokens = new_chain
            .iter()
            .map(|&n| session.services.tree.node_token(n))
            .collect();
    }
    if prev_target == target {
        return Some(());
    }
    let pressure = if meta.buttons != 0 { 0.5 } else { 0.0 };
    let exited: Vec<NodeId> = prev_chain
        .iter()
        .copied()
        .filter(|n| !new_chain.contains(n))
        .collect();
    let entered: Vec<NodeId> = new_chain
        .iter()
        .copied()
        .rev()
        .filter(|n| !prev_chain.contains(n))
        .collect();
    if let Some(pt) = prev_target {
        push_pointer_event(
            session,
            cmds,
            pt,
            target,
            "pointerout",
            true,
            true,
            true,
            meta,
            pressure,
            view,
            ts,
            viewport,
        )?;
    }
    for &n in &exited {
        push_pointer_event(
            session,
            cmds,
            n,
            target,
            "pointerleave",
            false,
            false,
            false,
            meta,
            pressure,
            view,
            ts,
            viewport,
        )?;
    }
    if let Some(pt) = prev_target {
        push_mouse_event(
            session, cmds, pt, target, "mouseout", true, true, true, meta, 0, view, ts, viewport,
        )?;
    }
    for &n in &exited {
        push_mouse_event(
            session,
            cmds,
            n,
            target,
            "mouseleave",
            false,
            false,
            false,
            meta,
            0,
            view,
            ts,
            viewport,
        )?;
    }
    if let Some(t) = target {
        push_pointer_event(
            session,
            cmds,
            t,
            prev_target,
            "pointerover",
            true,
            true,
            true,
            meta,
            pressure,
            view,
            ts,
            viewport,
        )?;
    }
    for &n in &entered {
        push_pointer_event(
            session,
            cmds,
            n,
            prev_target,
            "pointerenter",
            false,
            false,
            false,
            meta,
            pressure,
            view,
            ts,
            viewport,
        )?;
    }
    if let Some(t) = target {
        push_mouse_event(
            session,
            cmds,
            t,
            prev_target,
            "mouseover",
            true,
            true,
            true,
            meta,
            0,
            view,
            ts,
            viewport,
        )?;
    }
    for &n in &entered {
        push_mouse_event(
            session,
            cmds,
            n,
            prev_target,
            "mouseenter",
            false,
            false,
            false,
            meta,
            0,
            view,
            ts,
            viewport,
        )?;
    }
    Some(())
}

fn common_shadow_including_ancestor(session: &Session, a: NodeId, b: NodeId) -> Option<NodeId> {
    let ancestors_a = session.services.tree.shadow_including_ancestors(a);
    let ancestors_b = session.services.tree.shadow_including_ancestors(b);
    ancestors_a.into_iter().find(|n| ancestors_b.contains(n))
}

pub(crate) fn continue_step(
    session: &mut Session,
    step: InputCont,
    accepted: bool,
) -> Option<Output> {
    match step {
        InputCont::PointerMove { meta, target_token } => {
            if !accepted {
                return Some(Output::default());
            }
            let (doc, view) = realm_doc(session, meta.realm)?;
            let target = session.services.tree.node_from_token(doc, target_token)?;
            let viewport = session.services.viewport(doc);
            let ts = time_stamp(session, meta.realm);
            let mut cmds = Vec::new();
            session.services.clear_links();
            push_mouse_event(
                session,
                &mut cmds,
                target,
                None,
                "mousemove",
                true,
                true,
                true,
                meta,
                0,
                view,
                ts,
                viewport,
            )?;
            session.queue_data_links();
            Some(events::store_commands(session, cmds))
        }
        InputCont::PointerDown { meta, target_token } => {
            if !accepted {
                session
                    .input
                    .realms
                    .entry(meta.realm)
                    .or_default()
                    .down_canceled
                    .insert(meta.button, true);
                return Some(Output::default());
            }
            let (doc, view) = realm_doc(session, meta.realm)?;
            let target = session.services.tree.node_from_token(doc, target_token)?;
            let viewport = session.services.viewport(doc);
            let ts = time_stamp(session, meta.realm);
            let mut cmds = Vec::new();
            session.services.clear_links();
            push_mouse_event(
                session,
                &mut cmds,
                target,
                None,
                "mousedown",
                true,
                true,
                true,
                meta,
                meta.click_count,
                view,
                ts,
                viewport,
            )?;
            let cont = session
                .effects
                .alloc_input_cont(InputCont::MouseDown { meta, target_token });
            cmds.push(signals::continue_cmd(cont));
            session.queue_data_links();
            Some(events::store_commands(session, cmds))
        }
        InputCont::MouseDown { meta, target_token } => {
            if !accepted {
                return Some(Output::default());
            }
            if meta.button != 0 {
                return Some(Output::default());
            }
            let (doc, _) = realm_doc(session, meta.realm)?;
            let target = session.services.tree.node_from_token(doc, target_token)?;
            let viewport = session.services.viewport(doc);
            let next_focus = session.services.tree.focusable_ancestor(target, viewport);
            let prev_focus = session.services.tree.focused_node(doc);
            if next_focus == prev_focus {
                return Some(Output::default());
            }
            session.services.tree.set_focus(doc, next_focus);
            session.services.clear_links();
            let cmds =
                events::focus_transition_commands(session, prev_focus, next_focus, meta.realm)?;
            session.queue_data_links();
            Some(events::store_commands(session, cmds))
        }
        InputCont::PointerUp {
            meta,
            up_token,
            down_token,
            canceled,
        } => {
            if canceled {
                return Some(Output::default());
            }
            let (doc, view) = realm_doc(session, meta.realm)?;
            let Some(up_node) =
                up_token.and_then(|tok| session.services.tree.node_from_token(doc, tok))
            else {
                return Some(Output::default());
            };
            let viewport = session.services.viewport(doc);
            let ts = time_stamp(session, meta.realm);
            let mut cmds = Vec::new();
            session.services.clear_links();
            push_mouse_event(
                session,
                &mut cmds,
                up_node,
                None,
                "mouseup",
                true,
                true,
                true,
                meta,
                meta.click_count,
                view,
                ts,
                viewport,
            )?;
            let cont = session.effects.alloc_input_cont(InputCont::MouseUp {
                meta,
                up_token,
                down_token,
            });
            cmds.push(signals::continue_cmd(cont));
            session.queue_data_links();
            Some(events::store_commands(session, cmds))
        }
        InputCont::MouseUp {
            meta,
            up_token,
            down_token,
        } => {
            let (doc, view) = realm_doc(session, meta.realm)?;
            let viewport = session.services.viewport(doc);
            let ts = time_stamp(session, meta.realm);
            let up_node = up_token.and_then(|tok| session.services.tree.node_from_token(doc, tok));
            let down_node =
                down_token.and_then(|tok| session.services.tree.node_from_token(doc, tok));
            let mut cmds = Vec::new();
            session.services.clear_links();
            if meta.button == 2 {
                if let Some(target) = up_node {
                    push_pointer_event(
                        session,
                        &mut cmds,
                        target,
                        None,
                        "contextmenu",
                        true,
                        true,
                        true,
                        meta,
                        0.0,
                        view,
                        ts,
                        viewport,
                    )?;
                }
            } else if meta.button == 0
                && let (Some(u), Some(d)) = (up_node, down_node)
                && let Some(click_target) = if u == d {
                    Some(u)
                } else {
                    common_shadow_including_ancestor(session, d, u)
                }
                && !is_click_disabled(session, click_target)
                && session.effects.clicking.insert(click_target)
            {
                let saved = session.services.tree.snapshot_check_state(click_target);
                let was_toggle = session.services.tree.pre_activate_toggle(click_target);
                let click_handle = session.expose_node_handle(click_target)?;
                push_pointer_event(
                    session,
                    &mut cmds,
                    click_target,
                    None,
                    "click",
                    true,
                    true,
                    true,
                    meta,
                    0.0,
                    view,
                    ts,
                    viewport,
                )?;
                let cont =
                    session
                        .effects
                        .click_cont(click_target, click_handle, saved, was_toggle, true);
                cmds.push(signals::continue_cmd(cont));
                if meta.click_count >= 2 {
                    push_mouse_event(
                        session,
                        &mut cmds,
                        click_target,
                        None,
                        "dblclick",
                        true,
                        true,
                        true,
                        meta,
                        meta.click_count,
                        view,
                        ts,
                        viewport,
                    )?;
                }
            }
            if cmds.is_empty() {
                Some(Output::default())
            } else {
                session.queue_data_links();
                Some(events::store_commands(session, cmds))
            }
        }
    }
}

fn is_click_disabled(session: &Session, node: NodeId) -> bool {
    session.services.tree.is_disabled_control(node)
        || session
            .services
            .tree
            .shadow_including_ancestors(node)
            .into_iter()
            .skip(1)
            .any(|anc| {
                session.services.tree.is_html_tag(anc, "button")
                    && session.services.tree.is_disabled_control(anc)
            })
}

fn hit_matches_target(session: &Session, expected: NodeId, hit: Option<NodeId>) -> bool {
    let Some(h) = hit else {
        return false;
    };
    h == expected
        || session
            .services
            .tree
            .is_shadow_including_inclusive_ancestor(expected, h)
}

fn execute_input(session: &mut Session, realm: u32, raw: &str) -> Result<(Reply, Output), String> {
    let req: Request =
        serde_json::from_str(raw).map_err(|e| format!("Invalid input command: {e}"))?;
    let Some((doc, view)) = realm_doc(session, realm) else {
        return Err("No active document".into());
    };
    let viewport = session.services.viewport(doc);
    let ts = time_stamp(session, realm);
    match req {
        Request::Position { selector, force } => {
            let node = match session.services.tree.query_selector_first(doc, &selector) {
                Ok(Some(n)) => n,
                Ok(None) => return Ok((Reply::status("missing", None), Output::default())),
                Err(e) => return Err(e.message().to_string()),
            };
            if let Some(vis) =
                session
                    .services
                    .tree
                    .computed_style_prop(node, viewport, "visibility")
                && matches!(vis.as_str(), "hidden" | "collapse")
            {
                return Ok((Reply::status("hidden", None), Output::default()));
            }
            let Some(g) = session.services.tree.geometry(node, viewport) else {
                return Ok((Reply::status("hidden", None), Output::default()));
            };
            if g.width <= 0.0 || g.height <= 0.0 {
                return Ok((Reply::status("hidden", None), Output::default()));
            }
            let x = f64::from(g.x) + f64::from(g.width) / 2.0;
            let y = f64::from(g.y) + f64::from(g.height) / 2.0;
            if !force {
                let hit = session.services.tree.hit_test_deep(doc, x, y, viewport);
                if !hit_matches_target(session, node, hit) {
                    let reason = hit.map(|h| {
                        format!(
                            "element <{}> intercepts pointer events",
                            node_label(session, h)
                        )
                    });
                    return Ok((Reply::status("obscured", reason), Output::default()));
                }
            }
            let token = session.services.tree.node_token(node);
            Ok((
                Reply {
                    status: "ok",
                    x: Some(x),
                    y: Some(y),
                    token: Some(token),
                    reason: None,
                },
                Output::default(),
            ))
        }
        Request::Move {
            x,
            y,
            buttons,
            modifiers,
            expected_token,
            force,
        } => {
            let expected = if let Some(tok) = expected_token {
                let Some(node) = session.services.tree.node_from_token(doc, tok) else {
                    return Ok((
                        Reply::status("aborted", Some("target detached".into())),
                        Output::default(),
                    ));
                };
                Some(node)
            } else {
                None
            };
            let hit = session.services.tree.hit_test_deep(doc, x, y, viewport);
            let target = if let Some(node) = expected {
                if force {
                    if hit_matches_target(session, node, hit) {
                        hit
                    } else {
                        Some(node)
                    }
                } else if !hit_matches_target(session, node, hit) {
                    let reason = hit.map(|h| {
                        format!(
                            "element <{}> intercepts pointer events",
                            node_label(session, h)
                        )
                    });
                    return Ok((Reply::status("obscured", reason), Output::default()));
                } else {
                    hit
                }
            } else {
                hit
            };
            let meta = update_position_and_meta(session, realm, x, y, -1, buttons, 0, modifiers);
            let mut cmds = Vec::new();
            session.services.clear_links();
            push_hover_transition(session, &mut cmds, doc, view, ts, viewport, target, meta)
                .ok_or_else(|| "Failed to build hover events".to_owned())?;
            if let Some(t) = target {
                let pressure = if buttons != 0 { 0.5 } else { 0.0 };
                push_pointer_event(
                    session,
                    &mut cmds,
                    t,
                    None,
                    "pointermove",
                    true,
                    true,
                    true,
                    meta,
                    pressure,
                    view,
                    ts,
                    viewport,
                )
                .ok_or_else(|| "Failed to build pointermove event".to_owned())?;
                let target_token = session.services.tree.node_token(t);
                let cont = session
                    .effects
                    .alloc_input_cont(InputCont::PointerMove { meta, target_token });
                cmds.push(signals::continue_cmd(cont));
            }
            session.queue_data_links();
            let out = if cmds.is_empty() {
                Output::default()
            } else {
                events::store_commands(session, cmds)
            };
            Ok((Reply::ok(), out))
        }
        Request::Down {
            x,
            y,
            button,
            buttons,
            click_count,
            modifiers,
            expected_token,
            force,
        } => {
            let expected = if let Some(tok) = expected_token {
                let Some(node) = session.services.tree.node_from_token(doc, tok) else {
                    return Ok((
                        Reply::status("aborted", Some("target detached".into())),
                        Output::default(),
                    ));
                };
                if let Some(vis) =
                    session
                        .services
                        .tree
                        .computed_style_prop(node, viewport, "visibility")
                    && matches!(vis.as_str(), "hidden" | "collapse")
                {
                    return Ok((
                        Reply::status("aborted", Some("target hidden".into())),
                        Output::default(),
                    ));
                }
                let Some(g) = session.services.tree.geometry(node, viewport) else {
                    return Ok((
                        Reply::status("aborted", Some("target hidden".into())),
                        Output::default(),
                    ));
                };
                if g.width <= 0.0 || g.height <= 0.0 {
                    return Ok((
                        Reply::status("aborted", Some("target hidden".into())),
                        Output::default(),
                    ));
                }
                Some(node)
            } else {
                None
            };
            let raw_hit = session.services.tree.hit_test_deep(doc, x, y, viewport);
            let hit = if let Some(node) = expected {
                if force {
                    if hit_matches_target(session, node, raw_hit) {
                        raw_hit
                    } else {
                        Some(node)
                    }
                } else if !hit_matches_target(session, node, raw_hit) {
                    let reason = raw_hit.map(|h| {
                        format!(
                            "element <{}> intercepts pointer events",
                            node_label(session, h)
                        )
                    });
                    return Ok((Reply::status("obscured", reason), Output::default()));
                } else {
                    raw_hit
                }
            } else {
                raw_hit
            };
            let meta = update_position_and_meta(
                session,
                realm,
                x,
                y,
                button,
                buttons,
                click_count,
                modifiers,
            );
            let active_chain = hit
                .map(|t| session.services.tree.shadow_including_ancestors(t))
                .unwrap_or_default();
            session.services.tree.set_active_nodes(doc, active_chain);
            let target_tok = hit.map(|t| session.services.tree.node_token(t));
            {
                let st = session.input.realms.entry(realm).or_default();
                st.down_canceled.insert(button, false);
                if let Some(tok) = target_tok {
                    st.down_target_token.insert(button, tok);
                } else {
                    st.down_target_token.remove(&button);
                }
            }
            let mut cmds = Vec::new();
            session.services.clear_links();
            push_hover_transition(session, &mut cmds, doc, view, ts, viewport, hit, meta)
                .ok_or_else(|| "Failed to build hover transition".to_owned())?;
            if let (Some(t), Some(target_token)) = (hit, target_tok) {
                push_pointer_event(
                    session,
                    &mut cmds,
                    t,
                    None,
                    "pointerdown",
                    true,
                    true,
                    true,
                    meta,
                    0.5,
                    view,
                    ts,
                    viewport,
                )
                .ok_or_else(|| "Failed to build pointerdown event".to_owned())?;
                let cont = session
                    .effects
                    .alloc_input_cont(InputCont::PointerDown { meta, target_token });
                cmds.push(signals::continue_cmd(cont));
            }
            session.queue_data_links();
            let out = if cmds.is_empty() {
                Output::default()
            } else {
                events::store_commands(session, cmds)
            };
            Ok((Reply::ok(), out))
        }
        Request::Up {
            x,
            y,
            button,
            buttons,
            click_count,
            modifiers,
            expected_token,
            force,
        } => {
            session.services.tree.set_active_nodes(doc, Vec::new());
            let (down_token, canceled) = {
                let st = session.input.realms.entry(realm).or_default();
                (
                    st.down_target_token.remove(&button),
                    st.down_canceled.remove(&button).unwrap_or(false),
                )
            };
            let expected = if let Some(tok) = expected_token {
                let Some(node) = session.services.tree.node_from_token(doc, tok) else {
                    return Ok((
                        Reply::status("aborted", Some("target detached".into())),
                        Output::default(),
                    ));
                };
                Some(node)
            } else {
                None
            };
            let meta = update_position_and_meta(
                session,
                realm,
                x,
                y,
                button,
                buttons,
                click_count,
                modifiers,
            );
            let raw_hit = session.services.tree.hit_test_deep(doc, x, y, viewport);
            let hit = if let Some(node) = expected
                && force
                && !hit_matches_target(session, node, raw_hit)
            {
                Some(node)
            } else {
                raw_hit
            };
            let up_token = hit.map(|t| session.services.tree.node_token(t));
            let mut cmds = Vec::new();
            session.services.clear_links();
            push_hover_transition(session, &mut cmds, doc, view, ts, viewport, hit, meta)
                .ok_or_else(|| "Failed to build hover transition".to_owned())?;
            if let Some(t) = hit {
                push_pointer_event(
                    session,
                    &mut cmds,
                    t,
                    None,
                    "pointerup",
                    true,
                    true,
                    true,
                    meta,
                    0.0,
                    view,
                    ts,
                    viewport,
                )
                .ok_or_else(|| "Failed to build pointerup event".to_owned())?;
                let cont = session.effects.alloc_input_cont(InputCont::PointerUp {
                    meta,
                    up_token,
                    down_token,
                    canceled,
                });
                cmds.push(signals::continue_cmd(cont));
            }
            session.queue_data_links();
            let out = if cmds.is_empty() {
                Output::default()
            } else {
                events::store_commands(session, cmds)
            };
            Ok((Reply::ok(), out))
        }
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_input(
    session: *mut Session,
    realm: u32,
    command: *const u8,
    size: usize,
    out: *mut Output,
    sink: Option<unsafe extern "C" fn(*mut c_void, *const u8, usize)>,
    data: *mut c_void,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let emit = |text: &str| {
            if let Some(sink) = sink {
                unsafe { sink(data, text.as_ptr(), text.len()) };
            }
        };
        let Some(session) = (unsafe { session.as_mut() }) else {
            emit("Missing session");
            return 1;
        };
        if out.is_null() || size > isize::MAX as usize || (size != 0 && command.is_null()) {
            emit("Invalid input buffer");
            return 1;
        }
        let bytes = if size == 0 {
            &[][..]
        } else {
            unsafe { slice::from_raw_parts(command, size) }
        };
        let Ok(raw) = std::str::from_utf8(bytes) else {
            emit("Invalid UTF-8 input command");
            return 1;
        };
        match execute_input(session, realm, raw) {
            Ok((reply, effect)) => {
                match serde_json::to_string(&reply) {
                    Ok(json) => emit(&json),
                    Err(e) => {
                        emit(&format!("Failed to serialize input reply: {e}"));
                        return 1;
                    }
                }
                unsafe { out.write(effect) };
                0
            }
            Err(msg) => {
                emit(&msg);
                1
            }
        }
    }))
    .unwrap_or(1)
}
