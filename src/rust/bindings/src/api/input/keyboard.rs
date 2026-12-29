use super::*;
use pyv8c_web::dom::tree::TextEdit;
use pyv8c_web::runtime::events::{InputInfo, KeyboardInfo, ModifierState, WheelInfo};
use pyv8c_web::runtime::keys::{KeySpec, resolve_key};

pub(crate) enum PendingEdit {
    Insert(String),
    DeleteBackward,
    DeleteForward,
    SubmitForm,
}

pub(super) fn focus_fallback(session: &Session, doc: NodeId) -> Option<NodeId> {
    session
        .dom
        .tree
        .focused_node(doc)
        .or_else(|| {
            session
                .dom
                .tree
                .query_selector_first(doc, "body")
                .ok()
                .flatten()
        })
        .or_else(|| {
            session
                .dom
                .tree
                .query_selector_first(doc, "html")
                .ok()
                .flatten()
        })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn push_keyboard_event(
    session: &mut Session,
    cmds: &mut Vec<Command>,
    target: NodeId,
    kind: &str,
    spec: &KeySpec,
    char_code: i32,
    key_code: i32,
    repeat: bool,
    modifiers: u8,
    view: u64,
    ts: f64,
) -> Option<()> {
    let brand = *session.plan.classes.get("KeyboardEvent")?;
    let target_handle = session.expose_node_handle(target)?;
    let mut ev = pyv8c_web::runtime::events::keyboard_event(
        &kind.encode_utf16().collect::<Vec<_>>(),
        true,
        true,
        true,
        UiInfo {
            view,
            detail: 0,
            which: key_code as u32,
        },
        KeyboardInfo {
            key: spec.key.encode_utf16().collect(),
            code: spec.code.encode_utf16().collect(),
            location: spec.location,
            repeat,
            is_composing: false,
            char_code,
            key_code,
            modifiers: ModifierState::from_mask(modifiers),
        },
    );
    pyv8c_web::runtime::events::set_time_stamp(&mut ev, ts);
    let ev_id = session.insert(ev);
    cmds.push(commands::create_cmd(brand, ev_id));
    cmds.push(commands::dispatch_event_cmd(target_handle, ev_id));
    Some(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn push_input_event(
    session: &mut Session,
    cmds: &mut Vec<Command>,
    target: NodeId,
    kind: &str,
    cancelable: bool,
    input_type: &str,
    data: Option<&str>,
    view: u64,
    ts: f64,
) -> Option<()> {
    let brand = *session.plan.classes.get("InputEvent")?;
    let target_handle = session.expose_node_handle(target)?;
    let mut ev = pyv8c_web::runtime::events::input_event(
        &kind.encode_utf16().collect::<Vec<_>>(),
        true,
        cancelable,
        true,
        UiInfo {
            view,
            detail: 0,
            which: 0,
        },
        InputInfo {
            data: data.map(|s| s.encode_utf16().collect()),
            input_type: input_type.encode_utf16().collect(),
            is_composing: false,
            data_transfer: 0,
        },
    );
    pyv8c_web::runtime::events::set_time_stamp(&mut ev, ts);
    let ev_id = session.insert(ev);
    cmds.push(commands::create_cmd(brand, ev_id));
    cmds.push(commands::dispatch_event_cmd(target_handle, ev_id));
    Some(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn push_simple_event(
    session: &mut Session,
    cmds: &mut Vec<Command>,
    target: NodeId,
    kind: &str,
    bubbles: bool,
    cancelable: bool,
    composed: bool,
    ts: f64,
) -> Option<()> {
    let brand = *session.plan.classes.get("Event")?;
    let target_handle = session.expose_node_handle(target)?;
    let mut ev = pyv8c_web::runtime::events::event(
        &kind.encode_utf16().collect::<Vec<_>>(),
        bubbles,
        cancelable,
        composed,
        false,
    );
    pyv8c_web::runtime::events::set_time_stamp(&mut ev, ts);
    let ev_id = session.insert(ev);
    cmds.push(commands::create_cmd(brand, ev_id));
    cmds.push(commands::dispatch_event_cmd(target_handle, ev_id));
    Some(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_key_down(
    session: &mut Session,
    realm: u32,
    doc: NodeId,
    view: u64,
    ts: f64,
    key: String,
    text: Option<String>,
    modifiers: u8,
) -> Result<(Reply, Output), String> {
    let Some(spec) = resolve_key(&key, modifiers & 8 != 0) else {
        return Err(format!("Unknown key: {key}"));
    };
    let track_key = if spec.code.is_empty() {
        spec.key.clone()
    } else {
        spec.code.clone()
    };
    let repeat = !session
        .input
        .realms
        .entry(realm)
        .or_default()
        .pressed_keys
        .insert(track_key);
    let Some(target) = focus_fallback(session, doc) else {
        return Ok((Reply::ok(), Output::default()));
    };
    let target_token = session.dom.tree.node_token(target);
    let mut cmds = Vec::new();
    session.dom.clear_links();
    push_keyboard_event(
        session,
        &mut cmds,
        target,
        "keydown",
        &spec,
        0,
        spec.key_code,
        repeat,
        modifiers,
        view,
        ts,
    )
    .ok_or_else(|| "Failed to build keydown event".to_owned())?;
    let cont = session.effects.alloc_input_cont(InputCont::KeyDown {
        realm,
        target_token,
        spec,
        explicit_text: text,
        modifiers,
    });
    cmds.push(commands::continue_cmd(cont));
    session.queue_data_links();
    Ok((Reply::ok(), session.effects.store_commands(cmds)))
}

pub(super) fn handle_key_up(
    session: &mut Session,
    realm: u32,
    doc: NodeId,
    view: u64,
    ts: f64,
    key: String,
    modifiers: u8,
) -> Result<(Reply, Output), String> {
    let Some(spec) = resolve_key(&key, modifiers & 8 != 0) else {
        return Err(format!("Unknown key: {key}"));
    };
    let track_key = if spec.code.is_empty() {
        spec.key.clone()
    } else {
        spec.code.clone()
    };
    session
        .input
        .realms
        .entry(realm)
        .or_default()
        .pressed_keys
        .remove(&track_key);
    let Some(target) = focus_fallback(session, doc) else {
        return Ok((Reply::ok(), Output::default()));
    };
    let target_token = session.dom.tree.node_token(target);
    let mut cmds = Vec::new();
    session.dom.clear_links();
    push_keyboard_event(
        session,
        &mut cmds,
        target,
        "keyup",
        &spec,
        0,
        spec.key_code,
        false,
        modifiers,
        view,
        ts,
    )
    .ok_or_else(|| "Failed to build keyup event".to_owned())?;
    if spec.code == "Space" {
        let cont = session.effects.alloc_input_cont(InputCont::KeyUp {
            realm,
            target_token,
            code: spec.code,
        });
        cmds.push(commands::continue_cmd(cont));
    }
    session.queue_data_links();
    Ok((Reply::ok(), session.effects.store_commands(cmds)))
}

pub(super) fn handle_insert_text(
    session: &mut Session,
    realm: u32,
    doc: NodeId,
    view: u64,
    ts: f64,
    text: String,
) -> Result<(Reply, Output), String> {
    let Some(target) = session.dom.tree.focused_node(doc) else {
        return Ok((Reply::ok(), Output::default()));
    };
    if !session.dom.tree.is_text_editable_control(target) || text.is_empty() {
        return Ok((Reply::ok(), Output::default()));
    }
    let target_token = session.dom.tree.node_token(target);
    let mut cmds = Vec::new();
    session.dom.clear_links();
    push_input_event(
        session,
        &mut cmds,
        target,
        "beforeinput",
        true,
        "insertText",
        Some(&text),
        view,
        ts,
    )
    .ok_or_else(|| "Failed to build beforeinput event".to_owned())?;
    let cont = session.effects.alloc_input_cont(InputCont::BeforeInput {
        realm,
        target_token,
        input_type: "insertText".into(),
        data: Some(text.clone()),
        edit_kind: PendingEdit::Insert(text),
    });
    cmds.push(commands::continue_cmd(cont));
    session.queue_data_links();
    Ok((Reply::ok(), session.effects.store_commands(cmds)))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_wheel(
    session: &mut Session,
    realm: u32,
    doc: NodeId,
    view: u64,
    ts: f64,
    viewport: Option<pyv8c_web::css::Viewport>,
    x: f64,
    y: f64,
    delta_x: f64,
    delta_y: f64,
    modifiers: u8,
) -> Result<(Reply, Output), String> {
    let target = session
        .dom
        .tree
        .hit_test_deep(doc, x, y, viewport)
        .or_else(|| {
            session
                .dom
                .tree
                .query_selector_first(doc, "body")
                .ok()
                .flatten()
        })
        .or_else(|| {
            session
                .dom
                .tree
                .query_selector_first(doc, "html")
                .ok()
                .flatten()
        });
    let Some(target) = target else {
        return Ok((Reply::ok(), Output::default()));
    };
    let brand = session
        .plan
        .classes
        .get("WheelEvent")
        .copied()
        .ok_or_else(|| "Missing WheelEvent brand".to_owned())?;
    let (ox, oy) = offsets(session, target, viewport, x, y);
    let mut ev = pyv8c_web::runtime::events::wheel_event(
        &"wheel".encode_utf16().collect::<Vec<_>>(),
        true,
        true,
        true,
        UiInfo {
            view,
            detail: 0,
            which: 0,
        },
        MouseInfo {
            client_x: x,
            client_y: y,
            screen_x: x,
            screen_y: y,
            page_x: x,
            page_y: y,
            offset_x: ox,
            offset_y: oy,
            movement_x: 0,
            movement_y: 0,
            button: 0,
            buttons: 0,
            modifiers: ModifierState::from_mask(modifiers),
        },
        WheelInfo {
            delta_x,
            delta_y,
            delta_z: 0.0,
            delta_mode: 0,
            wheel_delta_x: -(delta_x * 3.0).round() as i32,
            wheel_delta_y: -(delta_y * 3.0).round() as i32,
            momentum: false,
        },
        0,
    );
    pyv8c_web::runtime::events::set_time_stamp(&mut ev, ts);
    let ev_id = session.insert(ev);
    let target_token = session.dom.tree.node_token(target);
    let mut cmds = Vec::new();
    session.dom.clear_links();
    let target_handle = session
        .expose_node_handle(target)
        .ok_or_else(|| "Failed to expose wheel target".to_owned())?;
    cmds.push(commands::create_cmd(brand, ev_id));
    cmds.push(commands::dispatch_event_cmd(target_handle, ev_id));
    let cont = session.effects.alloc_input_cont(InputCont::Wheel {
        realm,
        target_token,
        delta_x,
        delta_y,
    });
    cmds.push(commands::continue_cmd(cont));
    session.queue_data_links();
    Ok((Reply::ok(), session.effects.store_commands(cmds)))
}

pub(super) fn handle_focus(
    session: &mut Session,
    realm: u32,
    doc: NodeId,
    expected_token: u64,
) -> Result<(Reply, Output), String> {
    let Some(target) = session.dom.tree.node_from_token(doc, expected_token) else {
        return Ok((
            Reply::status("aborted", Some("target detached".into())),
            Output::default(),
        ));
    };
    let viewport = session.dom.viewport(doc);
    if !session.dom.tree.is_focusable(target, viewport) {
        return Ok((Reply::ok(), Output::default()));
    }
    let prev = session.dom.tree.focused_node(doc);
    if prev == Some(target) {
        return Ok((Reply::ok(), Output::default()));
    }
    session.dom.tree.set_focus(doc, Some(target));
    session.dom.clear_links();
    let cmds =
        crate::api::html::focus::focus_transition_commands(session, prev, Some(target), realm)
            .ok_or_else(|| "Failed to build focus transition".to_owned())?;
    session.queue_data_links();
    Ok((Reply::ok(), session.effects.store_commands(cmds)))
}

pub(super) fn handle_focus_and_fill(
    session: &mut Session,
    realm: u32,
    doc: NodeId,
    view: u64,
    ts: f64,
    expected_token: u64,
    value: String,
) -> Result<(Reply, Output), String> {
    let Some(target) = session.dom.tree.node_from_token(doc, expected_token) else {
        return Ok((
            Reply::status("aborted", Some("target detached".into())),
            Output::default(),
        ));
    };
    if !session.dom.tree.is_text_editable_control(target) {
        return Ok((
            Reply::status(
                "aborted",
                Some("Element is not an editable text control".into()),
            ),
            Output::default(),
        ));
    }
    let mut cmds = Vec::new();
    session.dom.clear_links();
    let prev = session.dom.tree.focused_node(doc);
    if prev != Some(target) {
        session.dom.tree.set_focus(doc, Some(target));
        let focus_cmds =
            crate::api::html::focus::focus_transition_commands(session, prev, Some(target), realm)
                .ok_or_else(|| "Failed to build focus transition".to_owned())?;
        cmds.extend(focus_cmds);
    }
    let changed = session
        .dom
        .tree
        .apply_text_edit(target, TextEdit::ReplaceAll(&value));
    if let Some(st) = session.input.realms.get_mut(&realm)
        && st.dirty_value_token == Some(expected_token)
    {
        st.dirty_value_token = None;
    }
    if changed {
        push_input_event(
            session,
            &mut cmds,
            target,
            "input",
            false,
            "insertReplacementText",
            Some(&value),
            view,
            ts,
        )
        .ok_or_else(|| "Failed to build input event".to_owned())?;
        push_simple_event(session, &mut cmds, target, "change", true, false, false, ts)
            .ok_or_else(|| "Failed to build change event".to_owned())?;
    }
    session.queue_data_links();
    let out = if cmds.is_empty() {
        Output::default()
    } else {
        session.effects.store_commands(cmds)
    };
    Ok((Reply::ok(), out))
}

pub(super) fn continue_keyboard(
    session: &mut Session,
    step: InputCont,
    accepted: bool,
) -> Option<Output> {
    match step {
        InputCont::KeyDown {
            realm,
            target_token,
            spec,
            explicit_text,
            modifiers,
        } => {
            if !accepted {
                return Some(Output::default());
            }
            let (doc, view) = realm_doc(session, realm)?;
            let target = session.dom.tree.node_from_token(doc, target_token)?;
            let ts = time_stamp(session, realm);
            let mut cmds = Vec::new();
            session.dom.clear_links();
            if spec.key == "Backspace" {
                if !session.dom.tree.is_text_editable_control(target) {
                    return Some(Output::default());
                }
                push_input_event(
                    session,
                    &mut cmds,
                    target,
                    "beforeinput",
                    true,
                    "deleteContentBackward",
                    None,
                    view,
                    ts,
                )?;
                let cont = session.effects.alloc_input_cont(InputCont::BeforeInput {
                    realm,
                    target_token,
                    input_type: "deleteContentBackward".into(),
                    data: None,
                    edit_kind: PendingEdit::DeleteBackward,
                });
                cmds.push(commands::continue_cmd(cont));
                session.queue_data_links();
                return Some(session.effects.store_commands(cmds));
            }
            if spec.key == "Delete" {
                if !session.dom.tree.is_text_editable_control(target) {
                    return Some(Output::default());
                }
                push_input_event(
                    session,
                    &mut cmds,
                    target,
                    "beforeinput",
                    true,
                    "deleteContentForward",
                    None,
                    view,
                    ts,
                )?;
                let cont = session.effects.alloc_input_cont(InputCont::BeforeInput {
                    realm,
                    target_token,
                    input_type: "deleteContentForward".into(),
                    data: None,
                    edit_kind: PendingEdit::DeleteForward,
                });
                cmds.push(commands::continue_cmd(cont));
                session.queue_data_links();
                return Some(session.effects.store_commands(cmds));
            }
            let text = explicit_text.clone().or_else(|| spec.text.clone());
            let char_code = if spec.key == "Enter" {
                Some(13)
            } else if modifiers & (1 | 2 | 4) == 0 {
                text.as_deref().and_then(|t| {
                    let mut chars = t.chars();
                    let ch = chars.next()?;
                    chars.next().is_none().then_some(ch as i32)
                })
            } else {
                None
            };
            if let Some(cc) = char_code {
                push_keyboard_event(
                    session, &mut cmds, target, "keypress", &spec, cc, cc, false, modifiers, view,
                    ts,
                )?;
                let cont = session.effects.alloc_input_cont(InputCont::KeyPress {
                    realm,
                    target_token,
                    spec,
                    explicit_text: text,
                });
                cmds.push(commands::continue_cmd(cont));
                session.queue_data_links();
                return Some(session.effects.store_commands(cmds));
            }
            Some(Output::default())
        }
        InputCont::KeyPress {
            realm,
            target_token,
            spec,
            explicit_text,
        } => {
            if !accepted {
                return Some(Output::default());
            }
            let (doc, view) = realm_doc(session, realm)?;
            let target = session.dom.tree.node_from_token(doc, target_token)?;
            let ts = time_stamp(session, realm);
            let mut cmds = Vec::new();
            session.dom.clear_links();
            if spec.key == "Enter" {
                if session.dom.tree.is_html_tag(target, "textarea")
                    && session.dom.tree.is_text_editable_control(target)
                {
                    push_input_event(
                        session,
                        &mut cmds,
                        target,
                        "beforeinput",
                        true,
                        "insertLineBreak",
                        None,
                        view,
                        ts,
                    )?;
                    let cont = session.effects.alloc_input_cont(InputCont::BeforeInput {
                        realm,
                        target_token,
                        input_type: "insertLineBreak".into(),
                        data: None,
                        edit_kind: PendingEdit::Insert("\n".into()),
                    });
                    cmds.push(commands::continue_cmd(cont));
                    session.queue_data_links();
                    return Some(session.effects.store_commands(cmds));
                }
                if session.dom.tree.is_html_tag(target, "input")
                    && session.dom.tree.is_text_editable_control(target)
                    && session.dom.tree.control_form_owner(target).is_some()
                {
                    push_input_event(
                        session,
                        &mut cmds,
                        target,
                        "beforeinput",
                        true,
                        "insertLineBreak",
                        None,
                        view,
                        ts,
                    )?;
                    let cont = session.effects.alloc_input_cont(InputCont::BeforeInput {
                        realm,
                        target_token,
                        input_type: "insertLineBreak".into(),
                        data: None,
                        edit_kind: PendingEdit::SubmitForm,
                    });
                    cmds.push(commands::continue_cmd(cont));
                    session.queue_data_links();
                    return Some(session.effects.store_commands(cmds));
                }
                if session.dom.tree.is_html_tag(target, "button")
                    && !is_click_disabled(session, target)
                {
                    let handle = session.expose_node_handle(target)?;
                    return crate::api::html::activation::click(session, handle);
                }
                return Some(Output::default());
            }
            if let Some(txt) = explicit_text
                && !txt.is_empty()
                && session.dom.tree.is_text_editable_control(target)
            {
                push_input_event(
                    session,
                    &mut cmds,
                    target,
                    "beforeinput",
                    true,
                    "insertText",
                    Some(&txt),
                    view,
                    ts,
                )?;
                let cont = session.effects.alloc_input_cont(InputCont::BeforeInput {
                    realm,
                    target_token,
                    input_type: "insertText".into(),
                    data: Some(txt.clone()),
                    edit_kind: PendingEdit::Insert(txt),
                });
                cmds.push(commands::continue_cmd(cont));
                session.queue_data_links();
                return Some(session.effects.store_commands(cmds));
            }
            Some(Output::default())
        }
        InputCont::BeforeInput {
            realm,
            target_token,
            input_type,
            data,
            edit_kind,
        } => {
            if !accepted {
                return Some(Output::default());
            }
            let (doc, view) = realm_doc(session, realm)?;
            let target = session.dom.tree.node_from_token(doc, target_token)?;
            let ts = time_stamp(session, realm);
            let mut cmds = Vec::new();
            session.dom.clear_links();
            match edit_kind {
                PendingEdit::SubmitForm => {
                    if let Some(form_node) = session.dom.tree.control_form_owner(target)
                        && session.dom.tree.connected(form_node)
                        && let Some(form_handle) = session.expose_node_handle(form_node)
                    {
                        let valid = session.dom.tree.form_no_validate(form_node, None)
                            || session.dom.tree.invalid_controls(form_node).is_empty();
                        if valid {
                            let sub_brand = *session.plan.classes.get("SubmitEvent")?;
                            let sub_ev = pyv8c_web::runtime::events::event_with_interface(
                                "SubmitEvent",
                                Some("Event"),
                                &"submit".encode_utf16().collect::<Vec<_>>(),
                                true,
                                true,
                                false,
                            );
                            let ev_id = session.insert(sub_ev);
                            let next_cont = session.effects.alloc_cont(
                                crate::api::events::Continuation::RequestSubmit {
                                    form_handle,
                                    submitter_handle: 0,
                                },
                            );
                            cmds.push(commands::create_cmd(sub_brand, ev_id));
                            cmds.push(commands::dispatch_event_cmd(form_handle, ev_id));
                            cmds.push(commands::continue_cmd(next_cont));
                        } else {
                            let ev_brand = *session.plan.classes.get("Event")?;
                            for inv in session.dom.tree.invalid_controls(form_node) {
                                if let Some(inv_h) = session.expose_node_handle(inv) {
                                    let ev = pyv8c_web::runtime::events::event(
                                        &"invalid".encode_utf16().collect::<Vec<_>>(),
                                        false,
                                        true,
                                        false,
                                        false,
                                    );
                                    let ev_id = session.insert(ev);
                                    cmds.push(commands::create_cmd(ev_brand, ev_id));
                                    cmds.push(commands::dispatch_event_cmd(inv_h, ev_id));
                                }
                            }
                        }
                    }
                }
                PendingEdit::Insert(text) => {
                    if session
                        .dom
                        .tree
                        .apply_text_edit(target, TextEdit::Insert(&text))
                    {
                        session
                            .input
                            .realms
                            .entry(realm)
                            .or_default()
                            .dirty_value_token = Some(target_token);
                        push_input_event(
                            session,
                            &mut cmds,
                            target,
                            "input",
                            false,
                            &input_type,
                            data.as_deref(),
                            view,
                            ts,
                        )?;
                    }
                }
                PendingEdit::DeleteBackward => {
                    if session
                        .dom
                        .tree
                        .apply_text_edit(target, TextEdit::DeleteBackward)
                    {
                        session
                            .input
                            .realms
                            .entry(realm)
                            .or_default()
                            .dirty_value_token = Some(target_token);
                        push_input_event(
                            session,
                            &mut cmds,
                            target,
                            "input",
                            false,
                            &input_type,
                            data.as_deref(),
                            view,
                            ts,
                        )?;
                    }
                }
                PendingEdit::DeleteForward => {
                    if session
                        .dom
                        .tree
                        .apply_text_edit(target, TextEdit::DeleteForward)
                    {
                        session
                            .input
                            .realms
                            .entry(realm)
                            .or_default()
                            .dirty_value_token = Some(target_token);
                        push_input_event(
                            session,
                            &mut cmds,
                            target,
                            "input",
                            false,
                            &input_type,
                            data.as_deref(),
                            view,
                            ts,
                        )?;
                    }
                }
            }
            if cmds.is_empty() {
                Some(Output::default())
            } else {
                session.queue_data_links();
                Some(session.effects.store_commands(cmds))
            }
        }
        InputCont::KeyUp {
            realm,
            target_token,
            code,
        } => {
            if !accepted || code != "Space" {
                return Some(Output::default());
            }
            let (doc, _) = realm_doc(session, realm)?;
            let target = session.dom.tree.node_from_token(doc, target_token)?;
            let is_activatable = (session.dom.tree.is_html_tag(target, "button")
                || (session.dom.tree.is_html_tag(target, "input")
                    && matches!(
                        session.dom.tree.input_type(target),
                        "checkbox" | "radio" | "button" | "submit" | "reset"
                    )))
                && !is_click_disabled(session, target);
            if !is_activatable {
                return Some(Output::default());
            }
            let handle = session.expose_node_handle(target)?;
            crate::api::html::activation::click(session, handle)
        }
        InputCont::Wheel {
            realm,
            target_token,
            delta_x,
            delta_y,
        } => {
            if !accepted {
                return Some(Output::default());
            }
            let (doc, _) = realm_doc(session, realm)?;
            let target = session.dom.tree.node_from_token(doc, target_token)?;
            let viewport = session.dom.viewport(doc);
            let ts = time_stamp(session, realm);
            let Some(scrolled) = session
                .dom
                .tree
                .wheel_scroll(target, viewport, delta_x, delta_y)
            else {
                return Some(Output::default());
            };
            let mut cmds = Vec::new();
            session.dom.clear_links();
            push_simple_event(
                session, &mut cmds, scrolled, "scroll", false, false, false, ts,
            )?;
            session.queue_data_links();
            Some(session.effects.store_commands(cmds))
        }
        _ => None,
    }
}
