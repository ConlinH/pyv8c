use crate::api::events::{Continuation, Output};
use crate::bridge::commands;
use crate::runtime::session::Session;
use pyv8c_web::dom::tree::NodeId;
pub(crate) fn click(session: &mut Session, receiver: u64) -> Option<Output> {
    let plan = &session.plan;
    let node = session.dom.node_id(receiver)?;
    if session.dom.tree.is_disabled_control(node) || !session.effects.clicking.insert(node) {
        return Some(Output::default());
    }
    let saved = session.dom.tree.snapshot_check_state(node);
    let was_toggle = session.dom.tree.pre_activate_toggle(node);
    let ev_brand = *plan
        .classes
        .get("PointerEvent")
        .or_else(|| plan.classes.get("MouseEvent"))
        .or_else(|| plan.classes.get("Event"))?;
    let mut ev = pyv8c_web::runtime::events::pointer_event(
        &"click".encode_utf16().collect::<Vec<_>>(),
        true,
        true,
        true,
        pyv8c_web::runtime::events::UiInfo::default(),
        pyv8c_web::runtime::events::MouseInfo::default(),
        pyv8c_web::runtime::events::PointerInfo {
            width: 1.0,
            height: 1.0,
            ..Default::default()
        },
        0,
    );
    if let Some(state) = pyv8c_web::runtime::events::state_mut(&mut ev) {
        state.trusted = false;
        state.synthetic_click = true;
    }
    let ev_id = session.insert(ev);
    let cont = session
        .effects
        .click_cont(node, receiver, saved, was_toggle, false);
    let cmds = vec![
        commands::create_cmd(ev_brand, ev_id),
        commands::dispatch_event_cmd(receiver, ev_id),
        commands::continue_cmd(cont),
    ];
    Some(session.effects.store_commands(cmds))
}
pub(crate) fn finish(
    session: &mut Session,
    accepted: bool,
    node: NodeId,
    handle: u64,
    saved: Option<(Option<bool>, bool, bool, Option<NodeId>)>,
    was_toggle: bool,
    trusted: bool,
) -> Option<Output> {
    session.effects.clicking.remove(&node);
    if !accepted {
        if let Some(s) = saved {
            session.dom.tree.revert_check_state(node, s);
        }
        return Some(Output::default());
    }
    let mut cmds = Vec::new();
    session.dom.clear_links();
    if was_toggle {
        let ev_brand = *session.plan.classes.get("Event")?;
        let inp_ev = pyv8c_web::runtime::events::event(
            &"input".encode_utf16().collect::<Vec<_>>(),
            true,
            false,
            true,
            false,
        );
        let inp_id = session.insert(inp_ev);
        let chg_ev = pyv8c_web::runtime::events::event(
            &"change".encode_utf16().collect::<Vec<_>>(),
            true,
            false,
            false,
            false,
        );
        let chg_id = session.insert(chg_ev);
        cmds.push(commands::create_cmd(ev_brand, inp_id));
        cmds.push(commands::dispatch_event_cmd(handle, inp_id));
        cmds.push(commands::create_cmd(ev_brand, chg_id));
        cmds.push(commands::dispatch_event_cmd(handle, chg_id));
    } else {
        let act_target = if session.dom.tree.label_associated_control(node).is_some()
            || session.dom.tree.button_is_submit(node)
            || session.dom.tree.button_is_reset(node)
        {
            Some((node, handle))
        } else {
            let mut found = None;
            for anc in session
                .dom
                .tree
                .shadow_including_ancestors(node)
                .into_iter()
                .skip(1)
            {
                if session.dom.tree.is_disabled_control(anc)
                    && session.dom.tree.is_html_tag(anc, "button")
                {
                    break;
                }
                if session.dom.tree.label_associated_control(anc).is_some()
                    || session.dom.tree.button_is_submit(anc)
                    || session.dom.tree.button_is_reset(anc)
                {
                    if !session.dom.tree.is_disabled_control(anc)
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
            if let Some(ctrl) = session.dom.tree.label_associated_control(act_node) {
                if !session.dom.tree.is_disabled_control(ctrl)
                    && session.effects.clicking.insert(ctrl)
                    && let Some(ctrl_handle) = session.expose_node_handle(ctrl)
                {
                    let ctrl_saved = session.dom.tree.snapshot_check_state(ctrl);
                    let ctrl_toggle = session.dom.tree.pre_activate_toggle(ctrl);
                    let ev_brand = *session
                        .plan
                        .classes
                        .get("PointerEvent")
                        .or_else(|| session.plan.classes.get("Event"))?;
                    let mut ev = pyv8c_web::runtime::events::pointer_event(
                        &"click".encode_utf16().collect::<Vec<_>>(),
                        true,
                        true,
                        true,
                        pyv8c_web::runtime::events::UiInfo::default(),
                        pyv8c_web::runtime::events::MouseInfo::default(),
                        pyv8c_web::runtime::events::PointerInfo {
                            width: 1.0,
                            height: 1.0,
                            ..Default::default()
                        },
                        0,
                    );
                    let trusted = trusted || session.plan.dom_rules.trusted_label_forwarding;
                    if let Some(state) = pyv8c_web::runtime::events::state_mut(&mut ev) {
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
                    cmds.push(commands::create_cmd(ev_brand, ev_id));
                    cmds.push(commands::dispatch_event_cmd(ctrl_handle, ev_id));
                    cmds.push(commands::continue_cmd(next_cont));
                }
            } else if session.dom.tree.button_is_submit(act_node)
                && let Some(form_node) = session.dom.tree.control_form_owner(act_node)
                && session.dom.tree.connected(form_node)
                && let Some(form_handle) = session.expose_node_handle(form_node)
            {
                let valid = session.dom.tree.form_no_validate(form_node, Some(act_node))
                    || session.dom.tree.invalid_controls(form_node).is_empty();
                if valid {
                    let sub_brand = *session.plan.classes.get("SubmitEvent")?;
                    let mut sub_ev = pyv8c_web::runtime::events::event_with_interface(
                        "SubmitEvent",
                        Some("Event"),
                        &"submit".encode_utf16().collect::<Vec<_>>(),
                        true,
                        true,
                        false,
                    );
                    if let Some(ev) = pyv8c_web::runtime::events::state_mut(&mut sub_ev) {
                        ev.submitter = act_handle;
                    }
                    let ev_id = session.insert(sub_ev);
                    let next_cont = session.effects.alloc_cont(Continuation::RequestSubmit {
                        form_handle,
                        submitter_handle: act_handle,
                    });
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
            } else if session.dom.tree.button_is_reset(act_node)
                && let Some(form_node) = session.dom.tree.control_form_owner(act_node)
                && let Some(form_handle) = session.expose_node_handle(form_node)
            {
                cmds.push(commands::dispatch_name_cmd(form_handle, c"reset".as_ptr()));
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
