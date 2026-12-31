//! Bindings for `AbstractRange`, `NodeRange`, `StaticRange`, `Range`, and `Selection`.
use crate::bridge::arguments::{Action, Arg, DataObject, Input, Inputs, Return, Session};
use crate::bridge::commands::{Command, Op, create_cmd};
use crate::runtime::objects::Cleanup;
use pyv8c_web::dom::tree::NodeId;
use pyv8c_web::dom::tree::range::SelectionDirection;
use pyv8c_web::object::Object;

const STATIC_RANGE_INIT: &[(&str, Input)] = &[
    ("endContainer", Input::Native("Node")),
    ("endOffset", Input::Unsigned),
    ("startContainer", Input::Native("Node")),
    ("startOffset", Input::Unsigned),
];

const COMPOSED_RANGES_OPTS: &[(&str, Input)] = &[(
    "shadowRoots",
    Input::Optional(&Input::Sequence(&Input::Native("ShadowRoot")), Some("[]")),
)];

#[derive(Clone, Copy)]
pub(crate) struct StaticRangeData {
    pub(crate) start_container: NodeId,
    pub(crate) start_offset: u32,
    pub(crate) end_container: NodeId,
    pub(crate) end_offset: u32,
}

#[derive(Clone, Copy)]
pub(crate) struct RangeTag;

#[derive(Clone, Copy)]
pub(crate) struct SelectionTag {
    pub(crate) scope: NodeId,
}

fn to_u32(n: f64) -> u32 {
    if !n.is_finite() || n == 0.0 {
        0
    } else {
        n.trunc().rem_euclid(4_294_967_296.0) as u32
    }
}

fn to_u16(n: f64) -> u16 {
    if !n.is_finite() || n == 0.0 {
        0
    } else {
        n.trunc().rem_euclid(65_536.0) as u16
    }
}

pub(crate) fn signature(owner: &str, key: &str, action: Action) -> Option<Inputs> {
    use Action::*;
    use Input::*;
    Some(match (owner, key, action) {
        ("StaticRange", "constructor", Construct) => &[RequiredSubsetDictionary(
            "StaticRangeInit",
            STATIC_RANGE_INIT,
        )],
        (
            "AbstractRange",
            "startContainer" | "startOffset" | "endContainer" | "endOffset" | "collapsed",
            Get,
        )
        | ("NodeRange", "startContainer" | "endContainer", Get)
        | ("Range", "commonAncestorContainer", Get) => &[],
        ("Range", "constructor", Construct) | ("Document", "createRange", Method) => &[],
        ("Range", "setStart" | "setEnd" | "comparePoint" | "isPointInRange", Method) => {
            &[Native("Node"), Unsigned]
        }
        (
            "Range",
            "setStartBefore" | "setStartAfter" | "setEndBefore" | "setEndAfter" | "selectNode"
            | "selectNodeContents" | "insertNode" | "surroundContents" | "intersectsNode",
            Method,
        ) => &[Native("Node")],
        ("Range", "collapse", Method) => &[Optional(&Boolean, Some("false"))],
        ("Range", "compareBoundaryPoints", Method) => &[Short, Native("Range")],
        (
            "Range",
            "deleteContents"
            | "extractContents"
            | "cloneContents"
            | "cloneRange"
            | "detach"
            | "toString"
            | "getBoundingClientRect"
            | "getClientRects",
            Method,
        ) => &[],
        ("Range", "createContextualFragment", Method) => &[Union(&[Text, Native("TrustedHTML")])],
        ("Window" | "Document" | "ShadowRoot", "getSelection", Method) => &[],
        (
            "Selection",
            "anchorNode" | "anchorOffset" | "focusNode" | "focusOffset" | "baseNode" | "baseOffset"
            | "extentNode" | "extentOffset" | "isCollapsed" | "rangeCount" | "type" | "direction",
            Get,
        ) => &[],
        ("Selection", "getRangeAt", Method) => &[Unsigned],
        ("Selection", "addRange" | "removeRange", Method) => &[Native("Range")],
        (
            "Selection",
            "removeAllRanges" | "empty" | "collapseToStart" | "collapseToEnd"
            | "deleteFromDocument" | "toString",
            Method,
        ) => &[],
        ("Selection", "collapse" | "setPosition", Method) => {
            &[Nullable(&Native("Node")), Optional(&Unsigned, Some("0"))]
        }
        ("Selection", "extend", Method) => &[Native("Node"), Optional(&Unsigned, Some("0"))],
        ("Selection", "setBaseAndExtent", Method) => &[
            Nullable(&Native("Node")),
            Unsigned,
            Nullable(&Native("Node")),
            Unsigned,
        ],
        ("Selection", "selectAllChildren", Method) => &[Native("Node")],
        ("Selection", "containsNode", Method) => {
            &[Native("Node"), Optional(&Boolean, Some("false"))]
        }
        ("Selection", "getComposedRanges", Method) => &[SubsetDictionary(
            "GetComposedRangesOptions",
            COMPOSED_RANGES_OPTS,
        )],
        _ => return None,
    })
}

fn new_range_handle(session: &mut Session, doc: NodeId) -> (u64, u32) {
    let brand = *session.plan.classes.get("Range").unwrap_or(&0);
    let obj = Object::host_object_with_base("Range", "AbstractRange", RangeTag);
    let handle = session.insert_owned(Cleanup::Range, obj);
    session.dom.tree.range_create(handle, doc);
    (handle, brand)
}

fn expose_selection(session: &mut Session, scope: NodeId) -> Option<u64> {
    if let Some(&existing) = session.dom.graph.selections.get(&scope) {
        return Some(existing);
    }
    let obj = Object::host_object_with_base("Selection", "Selection", SelectionTag { scope });
    let handle = session.insert_owned(Cleanup::Selection, obj);
    session.dom.graph.selections.insert(scope, handle);
    session.dom.graph.selection_scopes.insert(handle, scope);
    Some(handle)
}

fn expose_node_ret(session: &mut Session, node: NodeId) -> Option<Return> {
    session.dom.clear_links();
    let handle = session.expose_node_handle(node)?;
    session.queue_data_links();
    Some(Return::Object(handle))
}

fn set_selection_range(
    session: &mut Session,
    sel_handle: u64,
    scope: NodeId,
    new_range: Option<u64>,
    direction: SelectionDirection,
    created: bool,
) -> Return {
    let prev = session.dom.tree.selection_state(scope).range;
    session.dom.tree.selection_set(scope, new_range, direction);
    let mut cmds = Vec::new();
    if let Some(old_r) = prev
        && Some(old_r) != new_range
    {
        cmds.push(Command::new(Op::Unlink, sel_handle, old_r));
    }
    if let Some(r) = new_range
        && Some(r) != prev
    {
        if created {
            let brand = *session.plan.classes.get("Range").unwrap_or(&0);
            cmds.push(create_cmd(brand, r));
        }
        cmds.push(Command::new(Op::Link, sel_handle, r));
    }
    if cmds.is_empty() {
        Return::Undefined
    } else {
        session.effects.queue_related_commands(sel_handle, cmds);
        Return::UndefinedAndRetain(sel_handle)
    }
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
    match (owner, key, action) {
        ("StaticRange", "constructor", Action::Construct) => {
            // StaticRangeInit fields sorted alphabetically: endContainer, endOffset, startContainer, startOffset.
            let (
                Some(Arg::Handle(end_h)),
                Some(Arg::Number(end_off)),
                Some(Arg::Handle(start_h)),
                Some(Arg::Number(start_off)),
            ) = (args.first(), args.get(1), args.get(2), args.get(3))
            else {
                return None;
            };
            let start_node = session.dom.node_id(*start_h)?;
            let end_node = session.dom.node_id(*end_h)?;
            if let Err(e) = session.dom.tree.validate_static_range_node(start_node) {
                return Some(Return::DomException(e));
            }
            if let Err(e) = session.dom.tree.validate_static_range_node(end_node) {
                return Some(Return::DomException(e));
            }
            let obj = Object::host_object_with_base(
                "StaticRange",
                "AbstractRange",
                StaticRangeData {
                    start_container: start_node,
                    start_offset: to_u32(*start_off),
                    end_container: end_node,
                    end_offset: to_u32(*end_off),
                },
            );
            let handle = session.insert(obj);
            Some(Return::Bound(handle))
        }
        ("Range", "constructor", Action::Construct) => {
            let doc_h = session.timelines.get(&realm)?.window?.1;
            let doc = session.dom.node_id(doc_h)?;
            let obj = Object::host_object_with_base("Range", "AbstractRange", RangeTag);
            let handle = session.insert_owned(Cleanup::Range, obj);
            session.dom.tree.range_create(handle, doc);
            Some(Return::Bound(handle))
        }
        ("Document", "createRange", Action::Method) => {
            let doc = session.dom.node_id(receiver)?;
            let (handle, _) = new_range_handle(session, doc);
            Some(Return::Object(handle))
        }
        (
            "AbstractRange" | "NodeRange",
            "startContainer" | "startOffset" | "endContainer" | "endOffset" | "collapsed",
            Action::Get,
        ) => {
            let (sc, so, ec, eo) =
                if let Some(sr) = session.objects.typed::<StaticRangeData>(receiver) {
                    (
                        sr.start_container,
                        sr.start_offset,
                        sr.end_container,
                        sr.end_offset,
                    )
                } else {
                    let r = session.dom.tree.range_get(receiver)?;
                    (r.start.node, r.start.offset, r.end.node, r.end.offset)
                };
            Some(match key {
                "startContainer" => expose_node_ret(session, sc)?,
                "endContainer" => expose_node_ret(session, ec)?,
                "startOffset" => Return::Number(f64::from(so)),
                "endOffset" => Return::Number(f64::from(eo)),
                "collapsed" => Return::Boolean(sc == ec && so == eo),
                _ => return None,
            })
        }
        ("Range", "commonAncestorContainer", Action::Get) => {
            let r = session.dom.tree.range_get(receiver)?;
            let lca = session.dom.tree.common_ancestor(r.start.node, r.end.node);
            expose_node_ret(session, lca)
        }
        ("Range", "setStart" | "setEnd", Action::Method) => {
            let (Some(Arg::Handle(nh)), Some(Arg::Number(off))) = (args.first(), args.get(1))
            else {
                return None;
            };
            let node = session.dom.node_id(*nh)?;
            let offset = to_u32(*off);
            let res = if key == "setStart" {
                session.dom.tree.range_set_start(receiver, node, offset)
            } else {
                session.dom.tree.range_set_end(receiver, node, offset)
            };
            Some(res.map_or_else(Return::DomException, |()| Return::Undefined))
        }
        (
            "Range",
            "setStartBefore" | "setStartAfter" | "setEndBefore" | "setEndAfter" | "selectNode"
            | "selectNodeContents",
            Action::Method,
        ) => {
            let Arg::Handle(nh) = *args.first()? else {
                return None;
            };
            let node = session.dom.node_id(nh)?;
            let res = match key {
                "setStartBefore" => session.dom.tree.range_set_start_before(receiver, node),
                "setStartAfter" => session.dom.tree.range_set_start_after(receiver, node),
                "setEndBefore" => session.dom.tree.range_set_end_before(receiver, node),
                "setEndAfter" => session.dom.tree.range_set_end_after(receiver, node),
                "selectNode" => session.dom.tree.range_select_node(receiver, node),
                _ => session.dom.tree.range_select_node_contents(receiver, node),
            };
            Some(res.map_or_else(Return::DomException, |()| Return::Undefined))
        }
        ("Range", "collapse", Action::Method) => {
            let to_start = matches!(args.first(), Some(Arg::Boolean(true)));
            session.dom.tree.range_collapse(receiver, to_start);
            Some(Return::Undefined)
        }
        ("Range", "compareBoundaryPoints", Action::Method) => {
            let (Some(Arg::Number(how)), Some(Arg::Handle(src_h))) = (args.first(), args.get(1))
            else {
                return None;
            };
            match session
                .dom
                .tree
                .range_compare_boundary_points(receiver, to_u16(*how), *src_h)
            {
                Ok(v) => Some(Return::Number(f64::from(v))),
                Err(e) => Some(Return::DomException(e)),
            }
        }
        ("Range", "comparePoint", Action::Method) => {
            let (Some(Arg::Handle(nh)), Some(Arg::Number(off))) = (args.first(), args.get(1))
            else {
                return None;
            };
            let node = session.dom.node_id(*nh)?;
            match session
                .dom
                .tree
                .range_compare_point(receiver, node, to_u32(*off))
            {
                Ok(v) => Some(Return::Number(f64::from(v))),
                Err(e) => Some(Return::DomException(e)),
            }
        }
        ("Range", "isPointInRange", Action::Method) => {
            let (Some(Arg::Handle(nh)), Some(Arg::Number(off))) = (args.first(), args.get(1))
            else {
                return None;
            };
            let node = session.dom.node_id(*nh)?;
            match session
                .dom
                .tree
                .range_is_point_in_range(receiver, node, to_u32(*off))
            {
                Ok(v) => Some(Return::Boolean(v)),
                Err(e) => Some(Return::DomException(e)),
            }
        }
        ("Range", "intersectsNode", Action::Method) => {
            let Arg::Handle(nh) = *args.first()? else {
                return None;
            };
            let node = session.dom.node_id(nh)?;
            Some(Return::Boolean(
                session.dom.tree.range_intersects_node(receiver, node),
            ))
        }
        ("Range", "deleteContents", Action::Method) => {
            session.dom.tree.range_delete_contents(receiver);
            Some(Return::Undefined)
        }
        ("Range", "extractContents" | "cloneContents", Action::Method) => {
            let res = if key == "extractContents" {
                session.dom.tree.range_extract_contents(receiver)
            } else {
                session.dom.tree.range_clone_contents(receiver)
            };
            match res {
                Ok(frag) => expose_node_ret(session, frag),
                Err(e) => Some(Return::DomException(e)),
            }
        }
        ("Range", "insertNode", Action::Method) => {
            let Arg::Handle(nh) = *args.first()? else {
                return None;
            };
            let node = session.dom.node_id(nh)?;
            Some(
                session
                    .dom
                    .tree
                    .range_insert_node(receiver, node)
                    .map_or_else(Return::DomException, |()| Return::Undefined),
            )
        }
        ("Range", "surroundContents", Action::Method) => {
            let Arg::Handle(nh) = *args.first()? else {
                return None;
            };
            let node = session.dom.node_id(nh)?;
            Some(
                session
                    .dom
                    .tree
                    .range_surround_contents(receiver, node)
                    .map_or_else(Return::DomException, |()| Return::Undefined),
            )
        }
        ("Range", "cloneRange", Action::Method) => {
            let r = session.dom.tree.range_get(receiver)?;
            let doc = session.dom.tree.document(r.start.node);
            let (new_h, _) = new_range_handle(session, doc);
            session.dom.tree.range_clone(receiver, new_h);
            Some(Return::Object(new_h))
        }
        ("Range", "detach", Action::Method) => Some(Return::Undefined),
        ("Range", "toString", Action::Method) => {
            let s = session.dom.tree.range_to_string(receiver);
            Some(Return::Text(s.encode_utf16().collect()))
        }
        ("Range", "createContextualFragment", Action::Method) => {
            let text = match args.first()? {
                Arg::Text(t) => String::from_utf16_lossy(t),
                _ => return None,
            };
            match session
                .dom
                .tree
                .range_create_contextual_fragment(receiver, &text)
            {
                Ok(frag) => expose_node_ret(session, frag),
                Err(e) => Some(Return::DomException(e)),
            }
        }
        ("Range", "getBoundingClientRect", Action::Method) => {
            let r = session.dom.tree.range_get(receiver)?;
            let viewport = session.dom.viewport(r.start.node);
            let geom = session.dom.tree.range_bounding_rect(receiver, viewport);
            let handle = session.insert(geom.object());
            Some(Return::Object(handle))
        }
        ("Range", "getClientRects", Action::Method) => {
            let r = session.dom.tree.range_get(receiver)?;
            let viewport = session.dom.viewport(r.start.node);
            let rects = session.dom.tree.range_client_rects(receiver, viewport);
            let view = pyv8c_web::dom::tree::style::View::Rects(rects);
            let handle = session.insert_owned(Cleanup::Style, view.object());
            session.dom.styles.insert_rect_list(
                handle,
                match view {
                    pyv8c_web::dom::tree::style::View::Rects(v) => v,
                    _ => unreachable!(),
                },
            );
            Some(Return::Object(handle))
        }
        ("Window", "getSelection", Action::Method) => {
            let doc_h = session.timelines.get(&realm)?.window?.1;
            let doc = session.dom.node_id(doc_h)?;
            let handle = expose_selection(session, doc)?;
            Some(Return::Object(handle))
        }
        ("Document" | "ShadowRoot", "getSelection", Action::Method) => {
            let scope = session.dom.node_id(receiver)?;
            let handle = expose_selection(session, scope)?;
            Some(Return::Object(handle))
        }
        ("Selection", _, Action::Get) => {
            let &SelectionTag { scope, .. } = session.objects.typed::<SelectionTag>(receiver)?;
            let ep = session.dom.tree.selection_endpoints(scope);
            Some(match key {
                "rangeCount" => Return::Number(if ep.is_some() { 1.0 } else { 0.0 }),
                "type" => match ep {
                    None => Return::Text("None".encode_utf16().collect()),
                    Some((an, ao, fn_, fo, _)) if an == fn_ && ao == fo => {
                        Return::Text("Caret".encode_utf16().collect())
                    }
                    Some(_) => Return::Text("Range".encode_utf16().collect()),
                },
                "isCollapsed" => Return::Boolean(match ep {
                    None => true,
                    Some((an, ao, fn_, fo, _)) => an == fn_ && ao == fo,
                }),
                "direction" => Return::Text(
                    ep.map_or("none", |(_, _, _, _, d)| d.as_str())
                        .encode_utf16()
                        .collect(),
                ),
                "anchorNode" | "baseNode" => match ep {
                    Some((an, _, _, _, _)) => expose_node_ret(session, an)?,
                    None => Return::Null,
                },
                "focusNode" | "extentNode" => match ep {
                    Some((_, _, fn_, _, _)) => expose_node_ret(session, fn_)?,
                    None => Return::Null,
                },
                "anchorOffset" | "baseOffset" => {
                    Return::Number(f64::from(ep.map_or(0, |(_, ao, _, _, _)| ao)))
                }
                "focusOffset" | "extentOffset" => {
                    Return::Number(f64::from(ep.map_or(0, |(_, _, _, fo, _)| fo)))
                }
                _ => return None,
            })
        }
        ("Selection", "getRangeAt", Action::Method) => {
            let &SelectionTag { scope, .. } = session.objects.typed::<SelectionTag>(receiver)?;
            let Arg::Number(idx) = *args.first()? else {
                return None;
            };
            let idx = to_u32(idx);
            let st = session.dom.tree.selection_state(scope);
            let Some(r_handle) = st.range else {
                return Some(Return::Exception(
                    "IndexSizeError",
                    "Failed to execute 'getRangeAt' on 'Selection': 0 is not a valid index.",
                ));
            };
            if idx != 0 {
                return Some(Return::Exception(
                    "IndexSizeError",
                    "Failed to execute 'getRangeAt' on 'Selection': The index is out of range.",
                ));
            }
            Some(Return::Object(r_handle))
        }
        ("Selection", "addRange", Action::Method) => {
            let &SelectionTag { scope, .. } = session.objects.typed::<SelectionTag>(receiver)?;
            let Arg::Handle(r_handle) = *args.first()? else {
                return None;
            };
            if session.dom.tree.selection_state(scope).range.is_some() {
                return Some(Return::Undefined);
            }
            if session.dom.tree.range_get(r_handle).is_none() {
                return Some(Return::Undefined);
            }
            Some(set_selection_range(
                session,
                receiver,
                scope,
                Some(r_handle),
                SelectionDirection::None,
                false,
            ))
        }
        ("Selection", "removeRange", Action::Method) => {
            let &SelectionTag { scope, .. } = session.objects.typed::<SelectionTag>(receiver)?;
            let Arg::Handle(r_handle) = *args.first()? else {
                return None;
            };
            let st = session.dom.tree.selection_state(scope);
            if st.range != Some(r_handle) {
                return Some(Return::Exception(
                    "NotFoundError",
                    "Failed to execute 'removeRange' on 'Selection': The given range does not belong to the current selection.",
                ));
            }
            Some(set_selection_range(
                session,
                receiver,
                scope,
                None,
                SelectionDirection::None,
                false,
            ))
        }
        ("Selection", "removeAllRanges" | "empty", Action::Method) => {
            let &SelectionTag { scope, .. } = session.objects.typed::<SelectionTag>(receiver)?;
            Some(set_selection_range(
                session,
                receiver,
                scope,
                None,
                SelectionDirection::None,
                false,
            ))
        }
        ("Selection", "collapse" | "setPosition", Action::Method) => {
            let &SelectionTag { scope, .. } = session.objects.typed::<SelectionTag>(receiver)?;
            let Arg::Handle(nh) = *args.first()? else {
                return Some(set_selection_range(
                    session,
                    receiver,
                    scope,
                    None,
                    SelectionDirection::None,
                    false,
                ));
            };
            if nh == 0 {
                return Some(set_selection_range(
                    session,
                    receiver,
                    scope,
                    None,
                    SelectionDirection::None,
                    false,
                ));
            }
            let node = session.dom.node_id(nh)?;
            let offset = match args.get(1) {
                Some(Arg::Number(n)) => to_u32(*n),
                _ => 0,
            };
            let doc = session.dom.tree.document(scope);
            let (rh, _) = new_range_handle(session, doc);
            if let Err(e) = session.dom.tree.range_set_start(rh, node, offset) {
                session.dom.tree.range_remove(rh);
                return Some(Return::DomException(e));
            }
            session.dom.tree.range_collapse(rh, true);
            Some(set_selection_range(
                session,
                receiver,
                scope,
                Some(rh),
                SelectionDirection::None,
                true,
            ))
        }
        ("Selection", "collapseToStart" | "collapseToEnd", Action::Method) => {
            let &SelectionTag { scope, .. } = session.objects.typed::<SelectionTag>(receiver)?;
            let Some(rh) = session.dom.tree.selection_state(scope).range else {
                return Some(Return::Exception(
                    "InvalidStateError",
                    "There is no selection to collapse.",
                ));
            };
            session
                .dom
                .tree
                .range_collapse(rh, key == "collapseToStart");
            session
                .dom
                .tree
                .selection_set(scope, Some(rh), SelectionDirection::None);
            Some(Return::Undefined)
        }
        ("Selection", "setBaseAndExtent", Action::Method) => {
            let &SelectionTag { scope, .. } = session.objects.typed::<SelectionTag>(receiver)?;
            let (ah, ao, fh, fo) = (args.first()?, args.get(1)?, args.get(2)?, args.get(3)?);
            let (Arg::Number(ao), Arg::Number(fo)) = (ao, fo) else {
                return None;
            };
            let (ah, fh) = match (ah, fh) {
                (Arg::Handle(a), Arg::Handle(f)) if *a != 0 && *f != 0 => (*a, *f),
                (Arg::Missing | Arg::ExplicitUndefined | Arg::Handle(0), _)
                | (_, Arg::Missing | Arg::ExplicitUndefined | Arg::Handle(0)) => {
                    return Some(set_selection_range(
                        session,
                        receiver,
                        scope,
                        None,
                        SelectionDirection::None,
                        false,
                    ));
                }
                _ => return None,
            };
            let anchor = session.dom.node_id(ah)?;
            let anchor_off = to_u32(*ao);
            let focus = session.dom.node_id(fh)?;
            let focus_off = to_u32(*fo);
            let doc = session.dom.tree.document(scope);
            let (rh, _) = new_range_handle(session, doc);
            use pyv8c_web::dom::tree::range::Boundary;
            let cmp = session.dom.tree.compare_boundary_points_raw(
                Boundary {
                    node: anchor,
                    offset: anchor_off,
                },
                Boundary {
                    node: focus,
                    offset: focus_off,
                },
            );
            let (sn, so, en, eo, dir) = match cmp {
                Some(std::cmp::Ordering::Greater) => (
                    focus,
                    focus_off,
                    anchor,
                    anchor_off,
                    SelectionDirection::Backward,
                ),
                Some(std::cmp::Ordering::Less) => (
                    anchor,
                    anchor_off,
                    focus,
                    focus_off,
                    SelectionDirection::Forward,
                ),
                _ => (
                    anchor,
                    anchor_off,
                    focus,
                    focus_off,
                    SelectionDirection::None,
                ),
            };
            if let Err(e) = session.dom.tree.range_set_start(rh, sn, so) {
                session.dom.tree.range_remove(rh);
                return Some(Return::DomException(e));
            }
            if let Err(e) = session.dom.tree.range_set_end(rh, en, eo) {
                session.dom.tree.range_remove(rh);
                return Some(Return::DomException(e));
            }
            Some(set_selection_range(
                session,
                receiver,
                scope,
                Some(rh),
                dir,
                true,
            ))
        }
        ("Selection", "extend", Action::Method) => {
            let &SelectionTag { scope, .. } = session.objects.typed::<SelectionTag>(receiver)?;
            let Arg::Handle(nh) = *args.first()? else {
                return None;
            };
            let node = session.dom.node_id(nh)?;
            let offset = match args.get(1) {
                Some(Arg::Number(n)) => to_u32(*n),
                _ => 0,
            };
            let Some((anchor, ao, _, _, _)) = session.dom.tree.selection_endpoints(scope) else {
                return Some(Return::Exception(
                    "InvalidStateError",
                    "Failed to execute 'extend' on 'Selection': There is no selection to extend.",
                ));
            };
            use pyv8c_web::dom::tree::range::Boundary;
            let cmp = session.dom.tree.compare_boundary_points_raw(
                Boundary {
                    node: anchor,
                    offset: ao,
                },
                Boundary { node, offset },
            );
            let doc = session.dom.tree.document(scope);
            let (rh, _) = new_range_handle(session, doc);
            let (sn, so, en, eo, dir) = match cmp {
                Some(std::cmp::Ordering::Greater) => {
                    (node, offset, anchor, ao, SelectionDirection::Backward)
                }
                Some(std::cmp::Ordering::Less) => {
                    (anchor, ao, node, offset, SelectionDirection::Forward)
                }
                _ => (node, offset, node, offset, SelectionDirection::None),
            };
            if let Err(e) = session.dom.tree.range_set_start(rh, sn, so) {
                session.dom.tree.range_remove(rh);
                return Some(Return::DomException(e));
            }
            if let Err(e) = session.dom.tree.range_set_end(rh, en, eo) {
                session.dom.tree.range_remove(rh);
                return Some(Return::DomException(e));
            }
            Some(set_selection_range(
                session,
                receiver,
                scope,
                Some(rh),
                dir,
                true,
            ))
        }
        ("Selection", "selectAllChildren", Action::Method) => {
            let &SelectionTag { scope, .. } = session.objects.typed::<SelectionTag>(receiver)?;
            let Arg::Handle(nh) = *args.first()? else {
                return None;
            };
            let node = session.dom.node_id(nh)?;
            let doc = session.dom.tree.document(scope);
            let (rh, _) = new_range_handle(session, doc);
            if let Err(e) = session.dom.tree.range_select_node_contents(rh, node) {
                session.dom.tree.range_remove(rh);
                return Some(Return::DomException(e));
            }
            Some(set_selection_range(
                session,
                receiver,
                scope,
                Some(rh),
                SelectionDirection::Forward,
                true,
            ))
        }
        ("Selection", "deleteFromDocument", Action::Method) => {
            let &SelectionTag { scope, .. } = session.objects.typed::<SelectionTag>(receiver)?;
            if let Some(rh) = session.dom.tree.selection_state(scope).range {
                session.dom.tree.range_delete_contents(rh);
            }
            Some(Return::Undefined)
        }
        ("Selection", "containsNode", Action::Method) => {
            let &SelectionTag { scope, .. } = session.objects.typed::<SelectionTag>(receiver)?;
            let Arg::Handle(nh) = *args.first()? else {
                return None;
            };
            let node = session.dom.node_id(nh)?;
            let partial = matches!(args.get(1), Some(Arg::Boolean(true)));
            Some(Return::Boolean(
                session
                    .dom
                    .tree
                    .selection_contains_node(scope, node, partial),
            ))
        }
        ("Selection", "getComposedRanges", Action::Method) => {
            let &SelectionTag { scope, .. } = session.objects.typed::<SelectionTag>(receiver)?;
            let Some(rh) = session.dom.tree.selection_state(scope).range else {
                return Some(Return::Objects(Vec::new()));
            };
            let Some(r) = session.dom.tree.range_get(rh) else {
                return Some(Return::Objects(Vec::new()));
            };
            let brand = *session.plan.classes.get("StaticRange").unwrap_or(&0);
            let obj = Object::host_object_with_base(
                "StaticRange",
                "AbstractRange",
                StaticRangeData {
                    start_container: r.start.node,
                    start_offset: r.start.offset,
                    end_container: r.end.node,
                    end_offset: r.end.offset,
                },
            );
            let handle = session.insert(obj);
            Some(Return::Objects(vec![DataObject { handle, brand }]))
        }
        ("Selection", "toString", Action::Method) => {
            let &SelectionTag { scope, .. } = session.objects.typed::<SelectionTag>(receiver)?;
            let text = session
                .dom
                .tree
                .selection_state(scope)
                .range
                .map(|rh| session.dom.tree.range_to_string(rh))
                .unwrap_or_default();
            Some(Return::Text(text.encode_utf16().collect()))
        }
        _ => None,
    }
}
