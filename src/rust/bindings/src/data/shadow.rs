//! Shadow DOM methods, slot assignment, constructable CSSStyleSheet, and
//! adoptedStyleSheets bindings. All state lives on `Tree` / `style::Views`.
use super::{Action, Arg, DataObject, Input, Inputs, Return, Session};
use crate::service::Output as ServiceOutput;
use pyv8c_web::tree::{ShadowMode, SlotAssignment, style::Sheet};

const SHADOW_INIT: &[(&str, Input)] = &[
    ("clonable", Input::Optional(&Input::Boolean, None)),
    ("delegatesFocus", Input::Optional(&Input::Boolean, None)),
    ("mode", Input::Enum("ShadowRootMode", &["open", "closed"])),
    ("serializable", Input::Optional(&Input::Boolean, None)),
    (
        "slotAssignment",
        Input::Optional(
            &Input::Enum("SlotAssignmentMode", &["manual", "named"]),
            None,
        ),
    ),
];

const ASSIGNED_OPTS: &[(&str, Input)] =
    &[("flatten", Input::Optional(&Input::Boolean, Some("false")))];

const SHEET_INIT: &[(&str, Input)] = &[
    ("alternate", Input::Optional(&Input::Boolean, Some("false"))),
    ("disabled", Input::Optional(&Input::Boolean, Some("false"))),
    (
        "media",
        Input::Optional(
            &Input::Union(&[Input::Native("MediaList"), Input::Text]),
            Some(r#""""#),
        ),
    ),
];

pub(super) fn signature(owner: &str, key: &str, action: Action) -> Option<Inputs> {
    use Action::*;
    use Input::*;
    Some(match (owner, key, action) {
        ("Element", "attachShadow", Method) => {
            &[RequiredSubsetDictionary("ShadowRootInit", SHADOW_INIT)]
        }
        ("HTMLSlotElement", "assignedNodes" | "assignedElements", Method) => {
            &[Dictionary("AssignedNodesOptions", ASSIGNED_OPTS)]
        }
        ("HTMLSlotElement", "assign", Method) => {
            &[Variadic(&Union(&[Native("Element"), Native("Text")]))]
        }
        ("CSSStyleSheet", "constructor", Construct) => {
            &[SubsetDictionary("CSSStyleSheetInit", SHEET_INIT)]
        }
        ("CSSStyleSheet", "replaceSync" | "replace", Method) => &[Text],
        ("Document" | "ShadowRoot", "adoptedStyleSheets", Get) => &[],
        ("Document" | "ShadowRoot", "adoptedStyleSheets", Set) => {
            &[ObservableArray(&Native("CSSStyleSheet"))]
        }
        ("Document" | "ShadowRoot", "elementFromPoint" | "elementsFromPoint", Method) => {
            &[Double, Double]
        }
        ("PointerEvent", "getCoalescedEvents" | "getPredictedEvents", Method) => &[],
        _ => return None,
    })
}

fn validate_adopted_sheets(
    session: &Session,
    scope: pyv8c_web::tree::NodeId,
    handles: &[u64],
) -> Result<Vec<Sheet>, (&'static str, &'static str)> {
    let doc = session.services.tree.document(scope);
    let mut sheets = Vec::with_capacity(handles.len());
    for &h in handles {
        let Some(sheet) = session.services.style_sheet_for(h) else {
            return Err(("TypeError", "Value is not a CSSStyleSheet."));
        };
        if !sheet.is_constructed() {
            return Err((
                "NotAllowedError",
                "Failed to set adoptedStyleSheets: non-constructed stylesheets cannot be adopted.",
            ));
        }
        if sheet.owner_doc() != Some(doc) {
            return Err((
                "NotAllowedError",
                "Failed to set adoptedStyleSheets: stylesheet belongs to a different document.",
            ));
        }
        sheets.push(sheet);
    }
    Ok(sheets)
}

fn adopted_objects(
    session: &mut Session,
    scope: pyv8c_web::tree::NodeId,
) -> Option<Vec<DataObject>> {
    let sheets: Vec<Sheet> = session.services.tree.adopted_sheets(scope).to_vec();
    let doc = session.services.tree.document(scope);
    let mut out = Vec::with_capacity(sheets.len());
    for sheet in sheets {
        let (handle, brand) = session.expose_sheet_handle(doc, sheet)?;
        out.push(DataObject { handle, brand });
    }
    Some(out)
}

pub(super) fn execute(
    session: &mut Session,
    owner: &str,
    key: &str,
    action: Action,
    receiver: u64,
    realm: u32,
    args: &[Arg<'_>],
) -> Option<Return> {
    match (owner, key, action) {
        ("Element", "attachShadow", Action::Method) => {
            if args.len() != 5 {
                return None;
            }
            let clonable = matches!(args[0], Arg::Boolean(true));
            let delegates_focus = matches!(args[1], Arg::Boolean(true));
            let mode = match args[2] {
                Arg::Enum(1) => ShadowMode::Closed,
                _ => ShadowMode::Open,
            };
            let serializable = matches!(args[3], Arg::Boolean(true));
            let slot_assignment = match args[4] {
                Arg::Enum(0) => SlotAssignment::Manual,
                _ => SlotAssignment::Named,
            };
            let host = session.services.node_id(receiver)?;
            session.services.clear_links();
            match session.services.tree.attach_shadow(
                host,
                mode,
                delegates_focus,
                slot_assignment,
                clonable,
                serializable,
            ) {
                Ok(sr) => {
                    let handle = session.expose_node_handle(sr)?;
                    session.queue_data_links();
                    Some(Return::Object(handle))
                }
                Err(e) => Some(Return::DomException(e)),
            }
        }
        ("HTMLSlotElement", "assignedNodes" | "assignedElements", Action::Method) => {
            let flatten = matches!(args.first(), Some(Arg::Boolean(true)));
            let slot = session.services.node_id(receiver)?;
            let ids = if key == "assignedElements" {
                session.services.tree.slot_assigned_elements(slot, flatten)
            } else {
                session.services.tree.slot_assigned_nodes(slot, flatten)
            };
            session.services.clear_links();
            let mut objects = Vec::with_capacity(ids.len());
            for id in ids {
                let (handle, brand) = session.expose_node_pair(id)?;
                objects.push(DataObject { handle, brand });
            }
            session.queue_data_links();
            Some(Return::Objects(objects))
        }
        ("HTMLSlotElement", "assign", Action::Method) => {
            let slot = session.services.node_id(receiver)?;
            let mut nodes = Vec::new();
            for arg in args {
                match arg {
                    Arg::Group(_) => continue,
                    Arg::Handle(h) => {
                        if let Some(id) = session.services.node_id(*h) {
                            nodes.push(id);
                        }
                    }
                    _ => return None,
                }
            }
            session.services.clear_links();
            if let Err(e) = session.services.tree.slot_assign(slot, &nodes) {
                return Some(Return::DomException(e));
            }
            session.queue_data_links();
            Some(Return::Undefined)
        }
        ("CSSStyleSheet", "constructor", Action::Construct) => {
            let doc_handle = session.timelines.get(&realm)?.window?.1;
            let doc = session.services.node_id(doc_handle)?;
            let disabled = matches!(args.get(1), Some(Arg::Boolean(true)));
            let media = match args.get(2) {
                Some(Arg::Text(t)) => String::from_utf16_lossy(t),
                _ => String::new(),
            };
            let sheet = Sheet::constructed(doc, disabled, media);
            let handle = session.insert_sheet_view(doc, sheet)?;
            Some(Return::Bound(handle))
        }
        ("CSSStyleSheet", "replaceSync" | "replace", Action::Method) => {
            let [Arg::Text(text)] = args else {
                return None;
            };
            let sheet = session.services.style_sheet_for(receiver)?;
            if !sheet.is_constructed() {
                return Some(Return::Exception(
                    "NotAllowedError",
                    "Can't call replace/replaceSync on non-constructed CSSStyleSheets.",
                ));
            }
            sheet.replace_rules(&String::from_utf16_lossy(text));
            if let Some(doc) = sheet.owner_doc() {
                session.services.tree.clear_layout(doc);
            }
            if key == "replace" {
                Some(Return::Object(receiver))
            } else {
                Some(Return::Undefined)
            }
        }
        ("Document" | "ShadowRoot", "adoptedStyleSheets", Action::Get) => {
            let scope = session.services.node_id(receiver)?;
            let objects = adopted_objects(session, scope)?;
            Some(Return::Observable(objects))
        }
        ("Document" | "ShadowRoot", "adoptedStyleSheets", Action::Set) => {
            let scope = session.services.node_id(receiver)?;
            let mut handles = Vec::new();
            for arg in args {
                match arg {
                    Arg::Group(_) => continue,
                    Arg::Handle(h) => handles.push(*h),
                    _ => return None,
                }
            }
            let sheets = match validate_adopted_sheets(session, scope, &handles) {
                Ok(s) => s,
                Err(("TypeError", msg)) => return Some(Return::TypeError(msg)),
                Err((name, msg)) => return Some(Return::Exception(name, msg)),
            };
            session.services.tree.set_adopted_sheets(scope, sheets);
            let objects = adopted_objects(session, scope)?;
            Some(Return::Observable(objects))
        }
        ("Document" | "ShadowRoot", "elementFromPoint", Action::Method) => {
            let [Arg::Number(x), Arg::Number(y)] = args else {
                return None;
            };
            let scope = session.services.node_id(receiver)?;
            let viewport = session.services.viewport(scope);
            session.services.clear_links();
            let Some(hit) = session
                .services
                .tree
                .element_from_point(scope, *x, *y, viewport)
            else {
                return Some(Return::Null);
            };
            let handle = session.expose_node_handle(hit)?;
            session.queue_data_links();
            Some(Return::Object(handle))
        }
        ("Document" | "ShadowRoot", "elementsFromPoint", Action::Method) => {
            let [Arg::Number(x), Arg::Number(y)] = args else {
                return None;
            };
            let scope = session.services.node_id(receiver)?;
            let viewport = session.services.viewport(scope);
            let hits = session
                .services
                .tree
                .elements_from_point(scope, *x, *y, viewport);
            session.services.clear_links();
            let mut objects = Vec::with_capacity(hits.len());
            for id in hits {
                let (handle, brand) = session.expose_node_pair(id)?;
                objects.push(DataObject { handle, brand });
            }
            session.queue_data_links();
            Some(Return::Objects(objects))
        }
        ("PointerEvent", "getCoalescedEvents" | "getPredictedEvents", Action::Method) => {
            Some(Return::Objects(Vec::new()))
        }
        _ => None,
    }
}

#[unsafe(no_mangle)]
extern "C" fn bindings_drain_links(session: &mut Session, out: &mut ServiceOutput) -> bool {
    session.export_data_links(out);
    true
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_observable_sync(
    session: *mut Session,
    _slot: u32,
    realm: u32,
    owner: u64,
    items: *const u64,
    count: usize,
    out: *mut super::DataReply,
) -> bool {
    crate::reply(out, || {
        let session = unsafe { session.as_mut() }?;
        let scope = session.services.node_id(owner)?;
        let handles = if count == 0 {
            &[][..]
        } else if items.is_null() {
            return None;
        } else {
            unsafe { std::slice::from_raw_parts(items, count) }
        };
        let sheets = match validate_adopted_sheets(session, scope, handles) {
            Ok(s) => s,
            Err(("TypeError", msg)) => return Return::TypeError(msg).lower(session, realm),
            Err((name, msg)) => return Return::Exception(name, msg).lower(session, realm),
        };
        session.services.tree.set_adopted_sheets(scope, sheets);
        Return::Undefined.lower(session, realm)
    })
}
