//! Owner-local pointer/mouse/focus input state machine and event sequencing.
//! Crosses into V8 only via ordered `EffectCommand` batches; stores node tokens,
//! never raw `NodeId`s or V8 handles, across JS reentry.
use crate::{
    api::events::Output,
    bridge::commands::{self, Command},
    runtime::session::Session,
};
use pyv8c_web::{
    dom::tree::NodeId,
    runtime::events::{ModifierState, MouseInfo, PointerInfo, UiInfo},
    runtime::keys::KeySpec,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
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
    pressed_keys: HashSet<String>,
    dirty_value_token: Option<u64>,
}

#[derive(Default)]
pub(crate) struct State {
    realms: HashMap<u32, RealmInput>,
}

impl State {
    pub(crate) fn retire(&mut self, realm: u32) {
        self.realms.remove(&realm);
    }

    pub(crate) fn take_dirty_if(&mut self, realm: u32, token: u64) -> bool {
        if let Some(st) = self.realms.get_mut(&realm)
            && st.dirty_value_token == Some(token)
        {
            st.dirty_value_token = None;
            return true;
        }
        false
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
            modifiers: ModifierState::from_mask(self.modifiers),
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
    KeyDown {
        realm: u32,
        target_token: u64,
        spec: KeySpec,
        explicit_text: Option<String>,
        modifiers: u8,
    },
    KeyPress {
        realm: u32,
        target_token: u64,
        spec: KeySpec,
        explicit_text: Option<String>,
    },
    BeforeInput {
        realm: u32,
        target_token: u64,
        input_type: String,
        data: Option<String>,
        edit_kind: keyboard::PendingEdit,
    },
    KeyUp {
        realm: u32,
        target_token: u64,
        code: String,
    },
    Wheel {
        realm: u32,
        target_token: u64,
        delta_x: f64,
        delta_y: f64,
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
    KeyDown {
        key: String,
        #[serde(default)]
        text: Option<String>,
        #[serde(default)]
        modifiers: u8,
    },
    KeyUp {
        key: String,
        #[serde(default)]
        modifiers: u8,
    },
    InsertText {
        text: String,
    },
    Wheel {
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
        #[serde(default)]
        modifiers: u8,
    },
    Focus {
        expected_token: u64,
    },
    FocusAndFill {
        expected_token: u64,
        value: String,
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
    let doc = session.dom.node_id(doc_handle)?;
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
    viewport: Option<pyv8c_web::css::Viewport>,
    x: f64,
    y: f64,
) -> (f64, f64) {
    if let Some(g) = session.dom.tree.geometry(target, viewport) {
        (x - f64::from(g.x), y - f64::from(g.y))
    } else {
        (x, y)
    }
}

fn node_label(session: &Session, node: NodeId) -> String {
    let n = &session.dom.tree[node];
    let mut s = n.name.to_ascii_lowercase();
    if let Some(id) = n.attr("id")
        && !id.is_empty()
    {
        s.push('#');
        s.push_str(id);
    }
    s
}

mod continuation;
mod keyboard;
mod pointer;
pub(crate) use continuation::continue_step;
use pointer::*;
fn is_click_disabled(session: &Session, node: NodeId) -> bool {
    session.dom.tree.is_disabled_control(node)
        || session
            .dom
            .tree
            .shadow_including_ancestors(node)
            .into_iter()
            .skip(1)
            .any(|anc| {
                session.dom.tree.is_html_tag(anc, "button")
                    && session.dom.tree.is_disabled_control(anc)
            })
}

fn hit_matches_target(session: &Session, expected: NodeId, hit: Option<NodeId>) -> bool {
    let Some(h) = hit else {
        return false;
    };
    h == expected
        || session
            .dom
            .tree
            .is_shadow_including_inclusive_ancestor(expected, h)
}

fn execute_input(session: &mut Session, realm: u32, raw: &str) -> Result<(Reply, Output), String> {
    let req: Request =
        serde_json::from_str(raw).map_err(|e| format!("Invalid input command: {e}"))?;
    let Some((doc, view)) = realm_doc(session, realm) else {
        return Err("No active document".into());
    };
    let viewport = session.dom.viewport(doc);
    let ts = time_stamp(session, realm);
    match req {
        Request::Position { selector, force } => {
            let node = match session.dom.tree.query_selector_first(doc, &selector) {
                Ok(Some(n)) => n,
                Ok(None) => return Ok((Reply::status("missing", None), Output::default())),
                Err(e) => return Err(e.message().to_string()),
            };
            if let Some(vis) = session
                .dom
                .tree
                .computed_style_prop(node, viewport, "visibility")
                && matches!(vis.as_str(), "hidden" | "collapse")
            {
                return Ok((Reply::status("hidden", None), Output::default()));
            }
            let Some(g) = session.dom.tree.geometry(node, viewport) else {
                return Ok((Reply::status("hidden", None), Output::default()));
            };
            if g.width <= 0.0 || g.height <= 0.0 {
                return Ok((Reply::status("hidden", None), Output::default()));
            }
            let x = f64::from(g.x) + f64::from(g.width) / 2.0;
            let y = f64::from(g.y) + f64::from(g.height) / 2.0;
            if !force {
                let hit = session.dom.tree.hit_test_deep(doc, x, y, viewport);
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
            let token = session.dom.tree.node_token(node);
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
                let Some(node) = session.dom.tree.node_from_token(doc, tok) else {
                    return Ok((
                        Reply::status("aborted", Some("target detached".into())),
                        Output::default(),
                    ));
                };
                Some(node)
            } else {
                None
            };
            let hit = session.dom.tree.hit_test_deep(doc, x, y, viewport);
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
            session.dom.clear_links();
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
                let target_token = session.dom.tree.node_token(t);
                let cont = session
                    .effects
                    .alloc_input_cont(InputCont::PointerMove { meta, target_token });
                cmds.push(commands::continue_cmd(cont));
            }
            session.queue_data_links();
            let out = if cmds.is_empty() {
                Output::default()
            } else {
                session.effects.store_commands(cmds)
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
                let Some(node) = session.dom.tree.node_from_token(doc, tok) else {
                    return Ok((
                        Reply::status("aborted", Some("target detached".into())),
                        Output::default(),
                    ));
                };
                if let Some(vis) =
                    session
                        .dom
                        .tree
                        .computed_style_prop(node, viewport, "visibility")
                    && matches!(vis.as_str(), "hidden" | "collapse")
                {
                    return Ok((
                        Reply::status("aborted", Some("target hidden".into())),
                        Output::default(),
                    ));
                }
                let Some(g) = session.dom.tree.geometry(node, viewport) else {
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
            let raw_hit = session.dom.tree.hit_test_deep(doc, x, y, viewport);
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
                .map(|t| session.dom.tree.shadow_including_ancestors(t))
                .unwrap_or_default();
            session.dom.tree.set_active_nodes(doc, active_chain);
            let target_tok = hit.map(|t| session.dom.tree.node_token(t));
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
            session.dom.clear_links();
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
                cmds.push(commands::continue_cmd(cont));
            }
            session.queue_data_links();
            let out = if cmds.is_empty() {
                Output::default()
            } else {
                session.effects.store_commands(cmds)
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
            session.dom.tree.set_active_nodes(doc, Vec::new());
            let (down_token, canceled) = {
                let st = session.input.realms.entry(realm).or_default();
                (
                    st.down_target_token.remove(&button),
                    st.down_canceled.remove(&button).unwrap_or(false),
                )
            };
            let expected = if let Some(tok) = expected_token {
                let Some(node) = session.dom.tree.node_from_token(doc, tok) else {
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
            let raw_hit = session.dom.tree.hit_test_deep(doc, x, y, viewport);
            let hit = if let Some(node) = expected
                && force
                && !hit_matches_target(session, node, raw_hit)
            {
                Some(node)
            } else {
                raw_hit
            };
            let up_token = hit.map(|t| session.dom.tree.node_token(t));
            let mut cmds = Vec::new();
            session.dom.clear_links();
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
                cmds.push(commands::continue_cmd(cont));
            }
            session.queue_data_links();
            let out = if cmds.is_empty() {
                Output::default()
            } else {
                session.effects.store_commands(cmds)
            };
            Ok((Reply::ok(), out))
        }
        Request::KeyDown {
            key,
            text,
            modifiers,
        } => keyboard::handle_key_down(session, realm, doc, view, ts, key, text, modifiers),
        Request::KeyUp { key, modifiers } => {
            keyboard::handle_key_up(session, realm, doc, view, ts, key, modifiers)
        }
        Request::InsertText { text } => {
            keyboard::handle_insert_text(session, realm, doc, view, ts, text)
        }
        Request::Wheel {
            x,
            y,
            delta_x,
            delta_y,
            modifiers,
        } => keyboard::handle_wheel(
            session, realm, doc, view, ts, viewport, x, y, delta_x, delta_y, modifiers,
        ),
        Request::Focus { expected_token } => {
            keyboard::handle_focus(session, realm, doc, expected_token)
        }
        Request::FocusAndFill {
            expected_token,
            value,
        } => keyboard::handle_focus_and_fill(session, realm, doc, view, ts, expected_token, value),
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
