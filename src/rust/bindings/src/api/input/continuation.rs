use super::*;
fn common_shadow_including_ancestor(session: &Session, a: NodeId, b: NodeId) -> Option<NodeId> {
    let ancestors_a = session.dom.tree.shadow_including_ancestors(a);
    let ancestors_b = session.dom.tree.shadow_including_ancestors(b);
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
            let target = session.dom.tree.node_from_token(doc, target_token)?;
            let viewport = session.dom.viewport(doc);
            let ts = time_stamp(session, meta.realm);
            let mut cmds = Vec::new();
            session.dom.clear_links();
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
            Some(session.effects.store_commands(cmds))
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
            let target = session.dom.tree.node_from_token(doc, target_token)?;
            let viewport = session.dom.viewport(doc);
            let ts = time_stamp(session, meta.realm);
            let mut cmds = Vec::new();
            session.dom.clear_links();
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
            cmds.push(commands::continue_cmd(cont));
            session.queue_data_links();
            Some(session.effects.store_commands(cmds))
        }
        InputCont::MouseDown { meta, target_token } => {
            if !accepted {
                return Some(Output::default());
            }
            if meta.button != 0 {
                return Some(Output::default());
            }
            let (doc, _) = realm_doc(session, meta.realm)?;
            let target = session.dom.tree.node_from_token(doc, target_token)?;
            let viewport = session.dom.viewport(doc);
            let next_focus = session.dom.tree.focusable_ancestor(target, viewport);
            let prev_focus = session.dom.tree.focused_node(doc);
            if next_focus == prev_focus {
                return Some(Output::default());
            }
            session.dom.tree.set_focus(doc, next_focus);
            session.dom.clear_links();
            let cmds = crate::api::html::focus::focus_transition_commands(
                session, prev_focus, next_focus, meta.realm,
            )?;
            session.queue_data_links();
            Some(session.effects.store_commands(cmds))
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
            let Some(up_node) = up_token.and_then(|tok| session.dom.tree.node_from_token(doc, tok))
            else {
                return Some(Output::default());
            };
            let viewport = session.dom.viewport(doc);
            let ts = time_stamp(session, meta.realm);
            let mut cmds = Vec::new();
            session.dom.clear_links();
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
            cmds.push(commands::continue_cmd(cont));
            session.queue_data_links();
            Some(session.effects.store_commands(cmds))
        }
        InputCont::MouseUp {
            meta,
            up_token,
            down_token,
        } => {
            let (doc, view) = realm_doc(session, meta.realm)?;
            let viewport = session.dom.viewport(doc);
            let ts = time_stamp(session, meta.realm);
            let up_node = up_token.and_then(|tok| session.dom.tree.node_from_token(doc, tok));
            let down_node = down_token.and_then(|tok| session.dom.tree.node_from_token(doc, tok));
            let mut cmds = Vec::new();
            session.dom.clear_links();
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
                let saved = session.dom.tree.snapshot_check_state(click_target);
                let was_toggle = session.dom.tree.pre_activate_toggle(click_target);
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
                cmds.push(commands::continue_cmd(cont));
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
                Some(session.effects.store_commands(cmds))
            }
        }
        other => super::keyboard::continue_keyboard(session, other, accepted),
    }
}
