use super::*;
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

pub(super) fn dispatch(
    session: &mut Session,
    receiver: u64,
    event: u64,
    source: Source,
) -> Option<Output> {
    let reporter = Reporter::for_session(session);
    let composed = session
        .objects
        .get(&event)
        .and_then(pyv8c_web::runtime::events::state)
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
    if let Some(state) = session
        .objects
        .get(&event)
        .and_then(pyv8c_web::runtime::events::state)
    {
        runtime_log!(reporter, 0, "event.dispatch.started", {"event":event,"target":receiver,"event_type":String::from_utf16_lossy(&state.kind),"bubbles":state.bubbles,"cancelable":state.cancelable,"path_length":dispatch.path().len()});
    }
    session.objects.track_effects(event);
    session.effects.dispatches.insert(event, dispatch);
    Some(Output::new(Kind::Associate, event))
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
            .and_then(pyv8c_web::runtime::events::state)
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
    links: *mut crate::bridge::service::Output,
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
        pyv8c_web::runtime::events::prevent_default(event);
    }
}

pub(crate) fn resume(
    session: &mut Session,
    receiver: u64,
    argument: u64,
    cancel: bool,
) -> Option<Output> {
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
    if let Some(state) = pyv8c_web::runtime::events::state(event) {
        let level = dispatch_log_level(&state.kind);
        runtime_log!(reporter, level, "event.dispatch.finished", {"event":argument,"target":receiver,"event_type":String::from_utf16_lossy(&state.kind),"interrupted":cancel,"default_prevented":state.default_prevented});
    }
    if let Some(form_handle) = session.effects.pending_resets.remove(&argument) {
        if let Some(form_node) = session.dom.node_id(form_handle) {
            session.effects.resetting.remove(&form_node);
            if !cancel && result {
                session.dom.reset_form(form_node);
            }
        }
        return Some(Output::boolean(true));
    }
    Some(Output::boolean(result))
}
