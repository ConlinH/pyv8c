use super::*;
const RESIZE_BOX_OPTIONS: &[&str] = &["border-box", "content-box", "device-pixel-content-box"];
const RESIZE_OPTIONS: Input = Input::RequiredSubsetDictionary(
    "ResizeObserverOptions",
    &[(
        "box",
        Input::Optional(
            &Input::Enum("ResizeObserverBoxOptions", RESIZE_BOX_OPTIONS),
            Some("\"content-box\""),
        ),
    )],
);
pub(super) struct ResizeEntryData {
    target_handle: u64,
    snapshot: ResizeSnapshot,
    content_rect: Option<u64>,
    content_box: Option<u64>,
    border_box: Option<u64>,
    device_pixel_box: Option<u64>,
}
pub(crate) fn signature(owner: &str, key: &str, action: Action) -> Option<Inputs> {
    use Action::*;
    use Input::*;
    Some(match (owner, key, action) {
        ("ResizeObserver", "constructor", Construct) => &[Callback("ResizeObserverCallback")],
        ("ResizeObserver", "observe", Method) => &[Native("Element"), Overload(&RESIZE_OPTIONS)],
        ("ResizeObserver", "unobserve", Method) => &[Native("Element")],
        ("ResizeObserver", "disconnect", Method) => &[],
        (
            "ResizeObserverEntry",
            "target"
            | "contentRect"
            | "borderBoxSize"
            | "contentBoxSize"
            | "devicePixelContentBoxSize",
            Get,
        ) => &[],
        ("ResizeObserverSize", "inlineSize" | "blockSize", Get) => &[],
        _ => return None,
    })
}
fn size_object(session: &mut Session, size: BoxSize, brand: u32) -> DataObject {
    let handle = session.insert(pyv8c_web::Object::host_object_with_base(
        "ResizeObserverSize",
        "ResizeObserverSize",
        size,
    ));
    DataObject { handle, brand }
}

pub(crate) fn resize_entries(session: &mut Session, id: u64) -> Vec<DataObject> {
    let Some(&brand) = session.plan.classes.get("ResizeObserverEntry") else {
        return vec![];
    };
    let Some(group) = session.observers.group(id) else {
        return vec![];
    };
    let Some(ro) = group.resize.get_mut(&id) else {
        return vec![];
    };
    let batch = ro.deliver().collect::<Vec<_>>();
    batch
        .into_iter()
        .map(|(target_handle, snapshot)| {
            let obj = entry(session, "ResizeObserverEntry", brand, target_handle);
            session.observers.resize_entries.insert(
                obj.handle,
                ResizeEntryData {
                    target_handle,
                    snapshot,
                    content_rect: None,
                    content_box: None,
                    border_box: None,
                    device_pixel_box: None,
                },
            );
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
        ("ResizeObserver", "constructor", Construct) => {
            session.timelines.get(&realm)?;
            let id = session.insert_owned(
                Cleanup::LayoutObserver,
                pyv8c_web::Object::host_object("ResizeObserver"),
            );
            session
                .observers
                .register(id, realm)
                .resize
                .insert(id, Resize::default());
            Some(Return::Bound(id))
        }
        ("ResizeObserver", "observe", Method) => {
            let [Arg::Handle(target_handle), opt_box] = args else {
                return None;
            };
            let observed_box = match opt_box {
                Arg::Missing | Arg::ExplicitUndefined => ResizeBox::ContentBox,
                Arg::Enum(idx) => ResizeBox::from_enum_index(*idx)?,
                _ => return None,
            };
            let node = session.dom.node_id(*target_handle)?;
            let group = session.observers.group(receiver)?;
            let added =
                group
                    .resize
                    .get_mut(&receiver)?
                    .observe(node, *target_handle, observed_box);
            group.sizes.invalidate();
            if !added {
                return Some(Return::Undefined);
            }
            subscriptions(
                session,
                receiver,
                vec![Command::new(Op::Subscribe, *target_handle, receiver)],
            )
        }
        ("ResizeObserver", "unobserve", Method) => {
            let [Arg::Handle(target_handle)] = args else {
                return None;
            };
            let node = session.dom.node_id(*target_handle)?;
            let group = session.observers.group(receiver)?;
            if !group.resize.get_mut(&receiver)?.remove(node) {
                return Some(Return::Undefined);
            }
            group.sizes.invalidate();
            subscriptions(
                session,
                receiver,
                vec![Command::new(Op::Unsubscribe, *target_handle, receiver)],
            )
        }
        ("ResizeObserver", "disconnect", Method) => {
            let group = session.observers.group(receiver)?;
            group.sizes.invalidate();
            let cmds = group
                .resize
                .get_mut(&receiver)?
                .targets
                .drain(..)
                .map(|t| Command::new(Op::Unsubscribe, t.handle, receiver))
                .collect();
            subscriptions(session, receiver, cmds)
        }
        ("ResizeObserverEntry", prop, Get) => {
            let entry = session.observers.resize_entries.get(&receiver)?;
            match prop {
                "target" => Some(Return::Object(entry.target_handle)),
                "contentRect" => {
                    if let Some(id) = entry.content_rect {
                        return Some(Return::SameObject(id));
                    }
                    let [x, y, w, h] = entry.snapshot.content_rect;
                    let id = session.insert(rect::read_only(x, y, w, h));
                    if let Some(entry) = session.observers.resize_entries.get_mut(&receiver) {
                        entry.content_rect = Some(id);
                    }
                    Some(Return::SameObject(id))
                }
                "contentBoxSize" | "borderBoxSize" | "devicePixelContentBoxSize" => {
                    let (existing, size) = match prop {
                        "contentBoxSize" => (entry.content_box, entry.snapshot.content_box),
                        "borderBoxSize" => (entry.border_box, entry.snapshot.border_box),
                        _ => (
                            entry.device_pixel_box,
                            entry.snapshot.device_pixel_content_box,
                        ),
                    };
                    let brand = *session.plan.classes.get("ResizeObserverSize")?;
                    let item = if let Some(id) = existing {
                        DataObject { handle: id, brand }
                    } else {
                        let created = size_object(session, size, brand);
                        if let Some(entry) = session.observers.resize_entries.get_mut(&receiver) {
                            match prop {
                                "contentBoxSize" => entry.content_box = Some(created.handle),
                                "borderBoxSize" => entry.border_box = Some(created.handle),
                                _ => entry.device_pixel_box = Some(created.handle),
                            }
                        }
                        created
                    };
                    Some(Return::FrozenObjects(vec![item]))
                }
                _ => None,
            }
        }
        ("ResizeObserverSize", prop, Get) => {
            let size = session.objects.get(&receiver)?.downcast_ref::<BoxSize>()?;
            match prop {
                "inlineSize" => Some(Return::Number(size.inline_size)),
                "blockSize" => Some(Return::Number(size.block_size)),
                _ => None,
            }
        }
        _ => None,
    }
}
