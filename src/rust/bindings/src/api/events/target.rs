use super::*;
pub(super) fn handler(
    s: &mut Session,
    receiver: u64,
    key: &str,
    action: Action,
    set: bool,
) -> Option<Output> {
    let target = s.objects.get_mut(&receiver)?;
    let kind = key.encode_utf16().collect::<Vec<_>>();
    let old = pyv8c_web::runtime::events::handler(target, &kind);
    if action == Action::Get {
        return Some(Output::new(Kind::Handler, old.unwrap_or_default()));
    }
    let id = match (old, set) {
        (None, false) => return Some(Output::default()),
        (Some(id), false) => {
            pyv8c_web::runtime::events::remove(target, &kind, id, false)?;
            id
        }
        (Some(id), true) => id,
        (None, true) => {
            s.effects.next_callback = s.effects.next_callback.checked_add(1)?;
            let callback = s.effects.next_callback;
            if !pyv8c_web::runtime::events::add(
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
        refresh: s.effects.signals.changed(target, receiver)
            || s.dom.styles.media_query_refresh(receiver, target),
        ..Output::new(Kind::SetHandler, id)
    })
}

pub(super) fn invoke(
    session: &mut Session,
    key: &str,
    args: &Args,
    text: &[u16],
) -> Option<Output> {
    let receiver = args.receiver;
    let reporter = Reporter::for_session(session);
    let flag = |bit: u32| args.bits & (1 << bit) != 0;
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
            if pyv8c_web::runtime::events::add(target, text, listener) {
                runtime_log!(reporter, 0, "event.listener.added", {"target":receiver,"event_type":String::from_utf16_lossy(text),"callback":callback,"capture":flag(0),"once":flag(1),"passive":flag(2)});
                let mut out = if args.callback == 0 {
                    Output::new(Kind::Retain, callback)
                } else {
                    Output::default()
                };
                out.refresh = session.effects.signals.changed(target, receiver)
                    || session.dom.styles.media_query_refresh(receiver, target);
                if args.argument != 0 {
                    session.objects.track_effects(receiver);
                    session.effects.signals.watch(receiver, args.argument)?;
                    out.related = args.argument;
                }
                return Some(out);
            }
        } else if callback != 0
            && let Some(l) = pyv8c_web::runtime::events::remove(target, text, callback, flag(0))
        {
            runtime_log!(reporter, 0, "event.listener.removed", {"target":receiver,"event_type":String::from_utf16_lossy(text),"callback":callback});
            let mut out = if pyv8c_web::runtime::events::retained(target, callback) {
                Output::default()
            } else {
                Output::new(Kind::Release, callback)
            };
            out.refresh = session.effects.signals.changed(target, receiver)
                || session.dom.styles.media_query_refresh(receiver, target);
            if l.signal != 0 && !pyv8c_web::runtime::events::observes(target, l.signal) {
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
        let event = pyv8c_web::runtime::events::state(session.objects.get(&args.argument)?)?;
        if event.current_target != 0 {
            let error = pyv8c_web::primitives::exception::DomException::new(
                "Failed to execute 'dispatchEvent' on 'EventTarget': The event is already being dispatched.".into(),
                "InvalidStateError".into(),
            );
            return Some(Output {
                kind: Kind::Throw,
                length: *session.plan.classes.get("DOMException")? as usize,
                value: session.insert(error.into_object()),
                ..Default::default()
            });
        };
        return dispatch(session, receiver, args.argument, Source::Script);
    }
    None
}
