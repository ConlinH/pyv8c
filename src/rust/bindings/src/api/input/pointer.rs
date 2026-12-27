use super::*;
#[allow(clippy::too_many_arguments)]
pub(super) fn push_pointer_event(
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
    viewport: Option<pyv8c_web::css::Viewport>,
) -> Option<()> {
    let brand = *session
        .plan
        .classes
        .get("PointerEvent")
        .or_else(|| session.plan.classes.get("MouseEvent"))?;
    let target_handle = session.expose_node_handle(target)?;
    let related_handle = if let Some(r) = related {
        let rt = session.dom.tree.retarget_node(r, target);
        session.expose_node_handle(rt)?
    } else {
        0
    };
    let (ox, oy) = offsets(session, target, viewport, meta.x, meta.y);
    let mut ev = pyv8c_web::runtime::events::pointer_event(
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
    pyv8c_web::runtime::events::set_time_stamp(&mut ev, ts);
    let ev_id = session.insert(ev);
    cmds.push(commands::create_cmd(brand, ev_id));
    cmds.push(commands::dispatch_event_cmd(target_handle, ev_id));
    Some(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn push_mouse_event(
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
    viewport: Option<pyv8c_web::css::Viewport>,
) -> Option<()> {
    let brand = *session.plan.classes.get("MouseEvent")?;
    let target_handle = session.expose_node_handle(target)?;
    let related_handle = if let Some(r) = related {
        let rt = session.dom.tree.retarget_node(r, target);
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
    let mut ev = pyv8c_web::runtime::events::mouse_event(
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
    pyv8c_web::runtime::events::set_time_stamp(&mut ev, ts);
    let ev_id = session.insert(ev);
    cmds.push(commands::create_cmd(brand, ev_id));
    cmds.push(commands::dispatch_event_cmd(target_handle, ev_id));
    Some(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn update_position_and_meta(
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
pub(super) fn push_hover_transition(
    session: &mut Session,
    cmds: &mut Vec<Command>,
    doc: NodeId,
    view: u64,
    ts: f64,
    viewport: Option<pyv8c_web::css::Viewport>,
    target: Option<NodeId>,
    meta: EventMeta,
) -> Option<()> {
    let new_chain = target
        .map(|t| session.dom.tree.shadow_including_ancestors(t))
        .unwrap_or_default();
    let (prev_target, prev_chain) = {
        let st = session.input.realms.entry(meta.realm).or_default();
        let pt = st
            .last_target_token
            .and_then(|tok| session.dom.tree.node_from_token(doc, tok));
        let pc: Vec<NodeId> = st
            .hover_tokens
            .iter()
            .filter_map(|&tok| session.dom.tree.node_from_token(doc, tok))
            .collect();
        (pt, pc)
    };
    session.dom.tree.set_hover_nodes(doc, new_chain.clone());
    {
        let st = session.input.realms.entry(meta.realm).or_default();
        st.last_target_token = target.map(|t| session.dom.tree.node_token(t));
        st.hover_tokens = new_chain
            .iter()
            .map(|&n| session.dom.tree.node_token(n))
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
