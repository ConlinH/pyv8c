pub(crate) fn queue_blurred(s: &mut crate::runtime::session::Session) {
    for (doc_id, node) in s.dom.tree.take_blurred() {
        if let Some(realm) = s.dom.loading.owner(doc_id)
            && let Some(&brand) = s.plan.classes.get("FocusEvent")
        {
            let view = s
                .timelines
                .get(&realm)
                .and_then(|t| t.window)
                .map(|(w, _)| w)
                .unwrap_or(0);
            let ts = s
                .timelines
                .get(&realm)
                .and_then(|t| t.clock.read("now"))
                .unwrap_or(0.0);
            for (kind, bubbles) in [("blur", false), ("focusout", true)] {
                let mut ev = pyv8c_web::runtime::events::focus_event(
                    &kind.encode_utf16().collect::<Vec<_>>(),
                    bubbles,
                    false,
                    true,
                    pyv8c_web::runtime::events::UiInfo {
                        view,
                        detail: 0,
                        which: 0,
                    },
                    0,
                );
                pyv8c_web::runtime::events::set_time_stamp(&mut ev, ts);
                let ev_id = s.insert(ev);
                s.custom_elements
                    .queue_event_reaction(realm, node, ev_id, brand);
            }
        }
    }
}
use crate::api::events::Output;
use crate::bridge::commands;
use crate::runtime::session::Session;
pub(crate) fn focus_transition_commands(
    session: &mut Session,
    prev: Option<pyv8c_web::dom::tree::NodeId>,
    next: Option<pyv8c_web::dom::tree::NodeId>,
    realm: u32,
) -> Option<Vec<commands::Command>> {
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
    if let Some(p) = prev
        && session
            .input
            .take_dirty_if(realm, session.dom.tree.node_token(p))
        && let (Some(ev_brand), Some(p_handle)) = (
            session.plan.classes.get("Event").copied(),
            session.expose_node_handle(p),
        )
    {
        let mut chg = pyv8c_web::runtime::events::event(
            &"change".encode_utf16().collect::<Vec<_>>(),
            true,
            false,
            false,
            false,
        );
        pyv8c_web::runtime::events::set_time_stamp(&mut chg, time_stamp);
        let chg_id = session.insert(chg);
        cmds.push(commands::create_cmd(ev_brand, chg_id));
        cmds.push(commands::dispatch_event_cmd(p_handle, chg_id));
    }
    let mut push_focus_event = |target_node: pyv8c_web::dom::tree::NodeId,
                                other_node: Option<pyv8c_web::dom::tree::NodeId>,
                                kind: &str,
                                bubbles: bool|
     -> Option<()> {
        let target_handle = session.expose_node_handle(target_node)?;
        let related_target = if let Some(other) = other_node {
            let rt = session.dom.tree.retarget_node(other, target_node);
            session.expose_node_handle(rt)?
        } else {
            0
        };
        let mut ev = pyv8c_web::runtime::events::focus_event(
            &kind.encode_utf16().collect::<Vec<_>>(),
            bubbles,
            false,
            true,
            pyv8c_web::runtime::events::UiInfo {
                view,
                detail: 0,
                which: 0,
            },
            related_target,
        );
        pyv8c_web::runtime::events::set_time_stamp(&mut ev, time_stamp);
        let ev_id = session.insert(ev);
        cmds.push(commands::create_cmd(brand, ev_id));
        cmds.push(commands::dispatch_event_cmd(target_handle, ev_id));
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
pub(crate) fn invoke(session: &mut Session, key: &str, receiver: u64) -> Option<Output> {
    if key == "focus" {
        let node = session.dom.node_id(receiver)?;
        let viewport = session.dom.viewport(node);
        if !session.dom.tree.is_focusable(node, viewport) {
            return Some(Output::default());
        }
        let doc = session.dom.tree.document(node);
        let prev = session.dom.tree.focused_node(doc);
        if prev == Some(node) {
            return Some(Output::default());
        }
        session.dom.tree.set_focus(doc, Some(node));
        let realm = session.dom.loading.owner(doc).unwrap_or(0);
        session.dom.clear_links();
        let cmds = focus_transition_commands(session, prev, Some(node), realm)?;
        session.queue_data_links();
        return Some(session.effects.store_commands(cmds));
    }
    if key == "blur" {
        let node = session.dom.node_id(receiver)?;
        let doc = session.dom.tree.document(node);
        let prev = session.dom.tree.focused_node(doc);
        if prev != Some(node) {
            return Some(Output::default());
        }
        session.dom.tree.set_focus(doc, None);
        let realm = session.dom.loading.owner(doc).unwrap_or(0);
        session.dom.clear_links();
        let cmds = focus_transition_commands(session, prev, None, realm)?;
        session.queue_data_links();
        return Some(session.effects.store_commands(cmds));
    }
    None
}
