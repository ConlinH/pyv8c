use super::*;
const IO_INIT: Input = Input::Dictionary(
    "IntersectionObserverInit",
    &[
        ("delay", Input::Optional(&Input::Double, Some("0"))),
        (
            "root",
            Input::Optional(
                &Input::Nullable(&Input::Union(&[
                    Input::Native("Element"),
                    Input::Native("Document"),
                ])),
                Some("null"),
            ),
        ),
        ("rootMargin", Input::Optional(&Input::Text, Some("\"0px\""))),
        (
            "scrollMargin",
            Input::Optional(&Input::Text, Some("\"0px\"")),
        ),
        (
            "threshold",
            Input::Optional(
                &Input::Union(&[Input::Double, Input::Sequence(&Input::Double)]),
                Some("0"),
            ),
        ),
        (
            "trackVisibility",
            Input::Optional(&Input::Boolean, Some("false")),
        ),
    ],
);
pub(crate) fn signature(owner: &str, key: &str, action: Action) -> Option<Inputs> {
    use Action::*;
    use Input::*;
    Some(match (owner, key, action) {
        ("IntersectionObserver", "constructor", Construct) => {
            &[Callback("IntersectionObserverCallback"), IO_INIT]
        }
        (
            "IntersectionObserver",
            "root" | "rootMargin" | "scrollMargin" | "thresholds" | "delay" | "trackVisibility",
            Get,
        ) => &[],
        ("IntersectionObserver", "observe" | "unobserve", Method) => &[Native("Element")],
        ("IntersectionObserver", "disconnect" | "takeRecords", Method) => &[],
        (
            "IntersectionObserverEntry",
            "time" | "rootBounds" | "boundingClientRect" | "intersectionRect" | "isIntersecting"
            | "isVisible" | "intersectionRatio" | "target",
            Get,
        ) => &[],
        _ => return None,
    })
}
fn parse_io_thresholds(args: &[Arg<'_>]) -> Result<Vec<f32>, Return> {
    match args {
        [Arg::Missing | Arg::ExplicitUndefined] => Ok(vec![0.0]),
        [Arg::Number(v)] => parse_thresholds(&[*v]).map_err(Return::RangeError),
        [Arg::Group(n), rest @ ..] if rest.len() == *n => {
            let mut vals = Vec::with_capacity(*n);
            for item in rest {
                let Arg::Number(v) = item else {
                    return Err(Return::TypeError("Invalid threshold value"));
                };
                vals.push(*v);
            }
            parse_thresholds(&vals).map_err(Return::RangeError)
        }
        _ => Err(Return::TypeError("Invalid threshold argument")),
    }
}

pub(crate) fn intersection_entries(session: &mut Session, id: u64) -> Vec<DataObject> {
    let Some(&brand) = session.plan.classes.get("IntersectionObserverEntry") else {
        return vec![];
    };
    let Some(group) = session.observers.group(id) else {
        return vec![];
    };
    let Some(io) = group.intersection.get_mut(&id) else {
        return vec![];
    };
    let batch = io.deliver().collect::<Vec<_>>();
    batch
        .into_iter()
        .map(|(target, snapshot)| {
            let obj = entry(session, "IntersectionObserverEntry", brand, target);
            session
                .observers
                .io_entries
                .insert(obj.handle, (target, snapshot));
            obj
        })
        .collect()
}
pub(crate) fn execute(
    session: &mut Session,
    owner: &str,
    key: &str,
    action: Action,
    receiver: u64,
    realm: u32,
    args: &[Arg<'_>],
) -> Option<Return> {
    use Action::*;
    match (owner, key, action) {
        ("IntersectionObserver", "constructor", Construct) => {
            session.timelines.get(&realm)?;
            // Dictionary fields in alphabetical order: delay, root, rootMargin, scrollMargin, threshold, trackVisibility
            let [
                Arg::Number(delay_ms),
                root_arg,
                Arg::Text(root_margin_u16),
                Arg::Text(scroll_margin_u16),
                rest @ ..,
            ] = args
            else {
                return None;
            };
            let (Arg::Boolean(track_visibility), threshold_args) = rest.split_last()? else {
                return None;
            };
            if *track_visibility && *delay_ms < 100.0 {
                return Some(Return::Exception(
                    "NotSupportedError",
                    "Failed to construct 'IntersectionObserver': To enable the 'trackVisibility' option, you must also use a 'delay' option with a value of at least 100.",
                ));
            }
            let (root_handle, root_node) = match root_arg {
                Arg::Handle(0) | Arg::Missing | Arg::ExplicitUndefined => (None, None),
                Arg::Handle(h) => (Some(*h), Some(session.dom.node_id(*h)?)),
                _ => return None,
            };
            let root_margin = match parse_margin(&String::from_utf16_lossy(root_margin_u16)) {
                Ok(m) => m,
                Err(msg) => return Some(Return::Exception("SyntaxError", msg)),
            };
            let scroll_margin = match parse_margin(&String::from_utf16_lossy(scroll_margin_u16)) {
                Ok(m) => m,
                Err(msg) => return Some(Return::Exception("SyntaxError", msg)),
            };
            let thresholds = match parse_io_thresholds(threshold_args) {
                Ok(t) => t,
                Err(err) => return Some(err),
            };
            let id = session.insert_owned(
                Cleanup::LayoutObserver,
                pyv8c_web::Object::host_object("IntersectionObserver"),
            );
            session.observers.register(id, realm).intersection.insert(
                id,
                Intersection {
                    root_handle,
                    root_node,
                    root_margin,
                    scroll_margin,
                    thresholds,
                    delay_ms: *delay_ms,
                    track_visibility: *track_visibility,
                    observations: Vec::new(),
                },
            );
            if let Some(root_h) = root_handle {
                session.objects.track_effects(id);
                session
                    .effects
                    .queue_related_commands(id, vec![Command::new(Op::Link, id, root_h)]);
            }
            Some(Return::Bound(id))
        }
        ("IntersectionObserver", prop, Get) => {
            let io = session
                .observers
                .group(receiver)?
                .intersection
                .get(&receiver)?;
            match prop {
                "root" => Some(io.root_handle.map_or(Return::Null, Return::Object)),
                "rootMargin" => Some(Return::Text(
                    io.root_margin.serialize().encode_utf16().collect(),
                )),
                "scrollMargin" => Some(Return::Text(
                    io.scroll_margin.serialize().encode_utf16().collect(),
                )),
                "thresholds" => Some(Return::FrozenNumbers(
                    io.thresholds.iter().map(|&t| f64::from(t)).collect(),
                )),
                "delay" => Some(Return::Number(io.delay_ms)),
                "trackVisibility" => Some(Return::Boolean(io.track_visibility)),
                _ => None,
            }
        }
        ("IntersectionObserver", "observe", Method) => {
            let [Arg::Handle(target_handle)] = args else {
                return None;
            };
            let node = session.dom.node_id(*target_handle)?;
            let group = session.observers.group(receiver)?;
            if !group
                .intersection
                .get_mut(&receiver)?
                .observe(node, *target_handle)
            {
                return Some(Return::Undefined);
            }
            group.intersections.invalidate();
            subscriptions(
                session,
                receiver,
                vec![Command::new(Op::Subscribe, *target_handle, receiver)],
            )
        }
        ("IntersectionObserver", "unobserve", Method) => {
            let [Arg::Handle(target_handle)] = args else {
                return None;
            };
            let node = session.dom.node_id(*target_handle)?;
            let group = session.observers.group(receiver)?;
            if !group.intersection.get_mut(&receiver)?.remove(node) {
                return Some(Return::Undefined);
            }
            group.intersections.invalidate();
            subscriptions(
                session,
                receiver,
                vec![Command::new(Op::Unsubscribe, *target_handle, receiver)],
            )
        }
        ("IntersectionObserver", "disconnect", Method) => {
            let group = session.observers.group(receiver)?;
            group.intersections.invalidate();
            let cmds = group
                .intersection
                .get_mut(&receiver)?
                .observations
                .drain(..)
                .map(|t| Command::new(Op::Unsubscribe, t.handle, receiver))
                .collect();
            subscriptions(session, receiver, cmds)
        }
        ("IntersectionObserver", "takeRecords", Method) => Some(Return::ObjectsWithRetain(
            intersection_entries(session, receiver),
        )),
        ("IntersectionObserverEntry", prop, Get) => {
            let &(target_handle, snap) = session.observers.io_entries.get(&receiver)?;
            match prop {
                "time" => Some(Return::Number(snap.time)),
                "isIntersecting" => Some(Return::Boolean(snap.is_intersecting)),
                "isVisible" => Some(Return::Boolean(snap.is_visible)),
                "intersectionRatio" => Some(Return::Number(snap.intersection_ratio)),
                "target" => Some(Return::Object(target_handle)),
                "boundingClientRect" => {
                    let [x, y, w, h] = snap.bounding_client_rect;
                    let id = session.insert(rect::read_only(x, y, w, h));
                    Some(Return::Object(id))
                }
                "intersectionRect" => {
                    let [x, y, w, h] = snap.intersection_rect;
                    let id = session.insert(rect::read_only(x, y, w, h));
                    Some(Return::Object(id))
                }
                "rootBounds" => match snap.root_bounds {
                    Some([x, y, w, h]) => {
                        let id = session.insert(rect::read_only(x, y, w, h));
                        Some(Return::Object(id))
                    }
                    None => Some(Return::Null),
                },
                _ => None,
            }
        }
        _ => None,
    }
}
