use super::*;
use Action::*;

fn entry(interface: &str, action: Action, member: &str) -> Capability {
    capabilities()
        .into_iter()
        .find(|e| (e.interface, e.action, e.member) == (interface, action, member))
        .unwrap()
}

fn number(cap: Capability, object: &mut Object) -> f64 {
    let Value::Number(value) = (cap.invoke)(Some(object), &[]) else {
        panic!("expected number")
    };
    value
}

#[test]
fn writable_rect_shares_storage_and_preserves_special_edges() {
    let factory = entry("DOMRect", Static, "fromRect");
    assert_eq!(factory.fields, &["x", "y", "width", "height"]);
    let Value::Object(mut rect) = (factory.invoke)(None, &[4., -0., -3., 0.]) else {
        panic!()
    };
    let left = entry("DOMRectReadOnly", Get, "left");
    assert_eq!(number(left, &mut rect), 1.);
    assert!(number(entry("DOMRectReadOnly", Get, "bottom"), &mut rect).is_sign_negative());
    let set = entry("DOMRect", Set, "width");
    (set.invoke)(Some(&mut rect), &[f64::NAN]);
    assert!(number(left, &mut rect).is_nan());
    (set.invoke)(Some(&mut rect), &[f64::INFINITY]);
    assert_eq!(
        number(entry("DOMRectReadOnly", Get, "right"), &mut rect),
        f64::INFINITY
    );
}

#[test]
fn borrowed_setter_cannot_mutate_read_only_or_unrelated_payloads() {
    let new = entry("DOMPointReadOnly", Construct, "");
    let Value::Object(mut point) = (new.invoke)(None, &[]) else {
        panic!()
    };
    let set = entry("DOMPoint", Set, "x");
    (set.invoke)(Some(&mut point), &[99.]);
    assert_eq!(number(entry("DOMPointReadOnly", Get, "x"), &mut point), 0.);
    assert_eq!(number(entry("DOMPointReadOnly", Get, "w"), &mut point), 1.);
    assert!(!point.supports("DOMRectReadOnly"));
    let read = entry("DOMRectReadOnly", Get, "x");
    assert!(matches!(
        (read.invoke)(Some(&mut point), &[]),
        Value::Undefined
    ));
}

#[test]
fn shadow_dom_slots_cascade_and_flat_layout() {
    use crate::{
        document::Snapshot,
        protocol::service::{Argument, ResultValue},
        dom::tree::{
            ShadowMode, SlotAssignment, Tree,
            style::{Sheet, Viewport},
        },
    };
    let mut tree = Tree::default();
    let doc = tree.mount(Snapshot::blank());
    let body = tree
        .invoke(doc, "body", false, &[])
        .and_then(|v| match v {
            ResultValue::Node(id) => Some(id),
            _ => None,
        })
        .unwrap();
    let host = tree.create_element_raw(doc, "div").unwrap();
    tree.invoke(body, "appendChild", false, &[Argument::Node(host)])
        .unwrap();

    // Disallowed host throws NotSupportedError.
    let inp = tree.create_element_raw(doc, "input").unwrap();
    assert_eq!(
        tree.attach_shadow(
            inp,
            ShadowMode::Open,
            false,
            SlotAssignment::Named,
            false,
            false,
        )
        .unwrap_err()
        .name(),
        "NotSupportedError"
    );

    // Attach open named shadow root; duplicate throws NotSupportedError.
    let sr = tree
        .attach_shadow(
            host,
            ShadowMode::Open,
            false,
            SlotAssignment::Named,
            true,
            false,
        )
        .unwrap();
    assert_eq!(
        tree.attach_shadow(
            host,
            ShadowMode::Open,
            false,
            SlotAssignment::Named,
            false,
            false,
        )
        .unwrap_err()
        .name(),
        "NotSupportedError"
    );
    assert!(tree.is_shadow_root(sr));
    assert!(tree.connected(sr));
    assert!(matches!(
        tree.invoke(sr, "getRootNode", false, &[]),
        Some(ResultValue::Node(id)) if id == sr
    ));
    assert!(matches!(
        tree.invoke(sr, "getRootNode", false, &[Argument::Bool(true)]),
        Some(ResultValue::Node(id)) if id == doc
    ));

    // Named slot + light child + slotchange signal.
    let slot = tree.create_element_raw(doc, "slot").unwrap();
    tree.invoke(
        slot,
        "setAttribute",
        false,
        &[Argument::Text("name".into()), Argument::Text("hdr".into())],
    );
    let inner = tree.create_element_raw(doc, "div").unwrap();
    tree.invoke(sr, "appendChild", false, &[Argument::Node(inner)]);
    tree.invoke(inner, "appendChild", false, &[Argument::Node(slot)]);
    let light = tree.create_element_raw(doc, "span").unwrap();
    tree.invoke(
        light,
        "setAttribute",
        false,
        &[Argument::Text("slot".into()), Argument::Text("hdr".into())],
    );
    tree.invoke(host, "appendChild", false, &[Argument::Node(light)]);
    assert_eq!(tree.slot_assigned_nodes(slot, false), vec![light]);
    assert_eq!(tree.slot_assigned_elements(slot, false), vec![light]);
    assert_eq!(tree.assigned_slot_for_binding(light), Some(slot));
    assert_eq!(tree.take_signal_slots(), vec![slot]);

    // Adopted stylesheet with :host and ::slotted rules + flat-tree geometry.
    let sheet = Sheet::constructed(doc, false, String::new());
    sheet.replace_rules(":host { display: block; width: 120px; color: rgb(1, 2, 3); } ::slotted(span) { display: block; height: 25px; }");
    tree.set_adopted_sheets(sr, vec![sheet]);
    let vp = Some(Viewport {
        width: 800.0,
        height: 600.0,
    });
    assert_eq!(tree.geometry(host, vp).unwrap().width, 120.0);
    assert_eq!(tree.geometry(light, vp).unwrap().height, 25.0);

    // Closed shadow hides assignedSlot while manual slot.assign retains nodes.
    let closed_host = tree.create_element_raw(doc, "div").unwrap();
    let closed_sr = tree
        .attach_shadow(
            closed_host,
            ShadowMode::Closed,
            false,
            SlotAssignment::Manual,
            false,
            false,
        )
        .unwrap();
    let manual_slot = tree.create_element_raw(doc, "slot").unwrap();
    tree.invoke(
        closed_sr,
        "appendChild",
        false,
        &[Argument::Node(manual_slot)],
    );
    let outsider = tree.create_element_raw(doc, "p").unwrap();
    tree.slot_assign(manual_slot, &[outsider]).unwrap();
    assert!(tree.slot_assigned_nodes(manual_slot, false).is_empty());
    tree.invoke(
        closed_host,
        "appendChild",
        false,
        &[Argument::Node(outsider)],
    );
    assert_eq!(tree.slot_assigned_nodes(manual_slot, false), vec![outsider]);
    assert_eq!(tree.assigned_slot_for_binding(outsider), None);
}

#[test]
fn validity_state_will_validate_and_custom_element_names() {
    use crate::{
        document::Snapshot,
        protocol::service::Argument,
        dom::tree::{Tree, is_valid_custom_element_name},
    };
    let mut tree = Tree::default();
    let doc = tree.mount(Snapshot::blank());
    let input = tree.create_element_raw(doc, "input").unwrap();
    tree.invoke(
        input,
        "setAttribute",
        false,
        &[Argument::Text("required".into()), Argument::Text("".into())],
    );
    assert!(tree.will_validate(input));
    assert!(tree.validity(input).value_missing);
    assert!(!tree.validity(input).valid());

    // Pattern mismatch and custom error.
    tree.invoke(
        input,
        "setAttribute",
        false,
        &[
            Argument::Text("pattern".into()),
            Argument::Text("[a-z]{3}".into()),
        ],
    );
    tree.invoke(input, "value", true, &[Argument::Text("12".into())]);
    assert!(!tree.validity(input).value_missing);
    assert!(tree.validity(input).pattern_mismatch);
    tree.set_custom_validity(input, "nope");
    assert!(tree.validity(input).custom_error);
    assert_eq!(tree.validation_message(input), "nope");
    tree.set_custom_validity(input, "");
    assert!(!tree.validity(input).custom_error);

    // Programmatic value sets keep tooShort / tooLong false.
    let txt = tree.create_element_raw(doc, "input").unwrap();
    tree.invoke(
        txt,
        "setAttribute",
        false,
        &[
            Argument::Text("minlength".into()),
            Argument::Text("5".into()),
        ],
    );
    tree.invoke(
        txt,
        "setAttribute",
        false,
        &[
            Argument::Text("maxlength".into()),
            Argument::Text("6".into()),
        ],
    );
    tree.invoke(txt, "value", true, &[Argument::Text("a".into())]);
    assert!(!tree.validity(txt).too_short);
    tree.invoke(txt, "value", true, &[Argument::Text("abcdefgh".into())]);
    assert!(!tree.validity(txt).too_long);
    assert!(tree.validity(txt).valid());

    // Type / range / step mismatch.
    let num = tree.create_element_raw(doc, "input").unwrap();
    tree.invoke(
        num,
        "setAttribute",
        false,
        &[
            Argument::Text("type".into()),
            Argument::Text("number".into()),
        ],
    );
    tree.invoke(
        num,
        "setAttribute",
        false,
        &[Argument::Text("min".into()), Argument::Text("10".into())],
    );
    tree.invoke(
        num,
        "setAttribute",
        false,
        &[Argument::Text("max".into()), Argument::Text("20".into())],
    );
    tree.invoke(
        num,
        "setAttribute",
        false,
        &[Argument::Text("step".into()), Argument::Text("5".into())],
    );
    tree.invoke(num, "value", true, &[Argument::Text("5".into())]);
    assert!(tree.validity(num).range_underflow);
    tree.invoke(num, "value", true, &[Argument::Text("25".into())]);
    assert!(tree.validity(num).range_overflow);
    tree.invoke(num, "value", true, &[Argument::Text("12".into())]);
    assert!(tree.validity(num).step_mismatch);

    let email = tree.create_element_raw(doc, "input").unwrap();
    tree.invoke(
        email,
        "setAttribute",
        false,
        &[
            Argument::Text("type".into()),
            Argument::Text("email".into()),
        ],
    );
    tree.invoke(
        email,
        "value",
        true,
        &[Argument::Text("not-an-email".into())],
    );
    assert!(tree.validity(email).type_mismatch);

    // willValidate exclusions.
    let hidden = tree.create_element_raw(doc, "input").unwrap();
    tree.invoke(
        hidden,
        "setAttribute",
        false,
        &[
            Argument::Text("type".into()),
            Argument::Text("hidden".into()),
        ],
    );
    assert!(!tree.will_validate(hidden));
    let submit = tree.create_element_raw(doc, "input").unwrap();
    tree.invoke(
        submit,
        "setAttribute",
        false,
        &[
            Argument::Text("type".into()),
            Argument::Text("submit".into()),
        ],
    );
    assert!(tree.will_validate(submit));
    let fieldset = tree.create_element_raw(doc, "fieldset").unwrap();
    assert!(!tree.will_validate(fieldset));

    // Custom element name validation.
    assert!(is_valid_custom_element_name("x-foo"));
    assert!(is_valid_custom_element_name("my-el_1.2"));
    assert!(!is_valid_custom_element_name("foo"));
    assert!(!is_valid_custom_element_name("X-foo"));
    assert!(!is_valid_custom_element_name("1-foo"));
    assert!(!is_valid_custom_element_name("font-face"));
    assert!(!is_valid_custom_element_name("missing-glyph"));
}

#[test]
fn hit_testing_and_focus_states() {
    use crate::{
        document::Snapshot,
        protocol::service::{Argument, ResultValue},
        dom::tree::{ShadowMode, SlotAssignment, Tree, style::Viewport},
    };

    let mut tree = Tree::default();
    let doc = tree.mount(Snapshot::blank());
    let html_el = tree
        .invoke(doc, "documentElement", false, &[])
        .and_then(|v| match v {
            ResultValue::Node(id) => Some(id),
            _ => None,
        })
        .unwrap();
    let head = tree
        .invoke(doc, "head", false, &[])
        .and_then(|v| match v {
            ResultValue::Node(id) => Some(id),
            _ => None,
        })
        .unwrap();
    let body = tree
        .invoke(doc, "body", false, &[])
        .and_then(|v| match v {
            ResultValue::Node(id) => Some(id),
            _ => None,
        })
        .unwrap();
    let style_el = tree.create_element_raw(doc, "style").unwrap();
    tree.invoke(
        style_el,
        "textContent",
        true,
        &[Argument::Text(
            r#"
        html, body { margin: 0; padding: 0; }
        #a { position: absolute; left: 10px; top: 10px; width: 100px; height: 100px; z-index: 1; }
        #b { position: absolute; left: 50px; top: 50px; width: 80px; height: 80px; z-index: 2; }
        #top { position: absolute; left: 50px; top: 50px; width: 80px; height: 80px; z-index: 5; pointer-events: none; }
        #hid { position: absolute; left: 50px; top: 50px; width: 80px; height: 80px; z-index: 6; visibility: hidden; }
        #none { position: absolute; left: 50px; top: 50px; width: 80px; height: 80px; z-index: 7; display: none; }
        #peParent { position: absolute; left: 200px; top: 10px; width: 100px; height: 100px; pointer-events: none; }
        #peAuto { position: absolute; left: 0px; top: 0px; width: 40px; height: 40px; pointer-events: auto; }
        #host { position: absolute; left: 350px; top: 10px; width: 80px; height: 80px; }
    "#
            .into(),
        )],
    );
    tree.invoke(head, "appendChild", false, &[Argument::Node(style_el)]);
    tree.invoke(
        body,
        "innerHTML",
        true,
        &[Argument::Text(
            r#"
        <div id="a"></div>
        <div id="b"></div>
        <div id="top"></div>
        <div id="hid"></div>
        <div id="none"></div>
        <div id="peParent"><div id="peAuto"></div></div>
        <div id="host"></div>
        <div id="plain"></div>
        <button id="btn">ok</button>
    "#
            .into(),
        )],
    );
    let vp = Some(Viewport {
        width: 800.0,
        height: 600.0,
    });
    let by_id = |t: &Tree, id: &str| {
        t.query_selector_first(doc, &format!("#{id}"))
            .unwrap()
            .unwrap()
    };
    let a = by_id(&tree, "a");
    let b = by_id(&tree, "b");
    let pe_auto = by_id(&tree, "peAuto");
    let host = by_id(&tree, "host");
    let btn = by_id(&tree, "btn");
    let plain = by_id(&tree, "plain");

    assert_eq!(tree.element_from_point(doc, -1.0, 10.0, vp), None);
    assert_eq!(tree.element_from_point(doc, 900.0, 10.0, vp), None);
    assert_eq!(tree.element_from_point(doc, 70.0, 70.0, vp), Some(b));
    let stack = tree.elements_from_point(doc, 70.0, 70.0, vp);
    assert_eq!(stack, vec![b, a, html_el]);
    assert_eq!(tree.element_from_point(doc, 220.0, 20.0, vp), Some(pe_auto));
    assert_eq!(tree.element_from_point(doc, 280.0, 20.0, vp), Some(html_el));

    // Shadow DOM retargeting on hit test and activeElement.
    let sr = tree
        .attach_shadow(
            host,
            ShadowMode::Open,
            false,
            SlotAssignment::Named,
            false,
            false,
        )
        .unwrap();
    let inner = tree.create_element_raw(doc, "button").unwrap();
    tree.invoke(
        inner,
        "setAttribute",
        false,
        &[Argument::Text("id".into()), Argument::Text("inner".into())],
    );
    tree.invoke(
        inner,
        "setAttribute",
        false,
        &[
            Argument::Text("style".into()),
            Argument::Text("display:block;width:60px;height:60px;".into()),
        ],
    );
    tree.invoke(sr, "appendChild", false, &[Argument::Node(inner)]);
    assert_eq!(tree.element_from_point(doc, 370.0, 30.0, vp), Some(host));
    assert_eq!(tree.element_from_point(sr, 370.0, 30.0, vp), Some(inner));

    // Initial activeElement is body; plain div is not focusable; button is.
    assert_eq!(tree.active_element(doc), Some(body));
    assert!(!tree.is_focusable(plain, vp));
    assert!(tree.is_focusable(btn, vp));
    assert!(tree.is_focusable(inner, vp));

    tree.set_focus(doc, Some(inner));
    assert_eq!(tree.active_element(doc), Some(host));
    assert_eq!(tree.active_element(sr), Some(inner));
    assert!(tree.is_focused(inner));
    assert!(tree.is_focus_within(host));
    assert!(tree.is_focus_within(body));

    tree.set_hover_nodes(doc, vec![inner, host, body]);
    tree.set_active_nodes(doc, vec![inner, host]);
    assert!(tree.is_hovered(inner));
    assert!(tree.is_active(host));

    // Removing focused node clears focus, hover, and active state.
    tree.invoke(inner, "remove", false, &[]);
    assert_eq!(tree.focused_node(doc), None);
    assert_eq!(tree.active_element(doc), Some(body));
    assert_eq!(tree.active_element(sr), None);
    assert!(!tree.is_hovered(inner));
    assert!(!tree.is_active(inner));
}
