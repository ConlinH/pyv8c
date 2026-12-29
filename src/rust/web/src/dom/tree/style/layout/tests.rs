use super::{Tree, Viewport};
use crate::dom::document::{Node, Snapshot};

#[test]
fn frame_viewport_excludes_decoration_and_transforms_after_reflow() {
    let mut snapshot = Snapshot::blank();
    snapshot.nodes[3].children.push(4);
    snapshot.nodes.push(Node {
        kind: 1,
        name: "iframe".into(),
        parent: Some(3),
        ..Node::default()
    });
    let mut tree = Tree::default();
    let doc = tree.mount(snapshot);
    let body = tree.section(doc, false).unwrap();
    let frame = tree.element(body).unwrap();
    let viewport = Some(Viewport {
        width: 640.,
        height: 480.,
    });
    let g = tree.geometry(frame, viewport).unwrap();
    assert_eq!(
        (g.content_width, g.content_height, g.width, g.height),
        (300., 150., 304., 154.)
    );

    tree.set_attr(
        frame,
        "style",
        Some("box-sizing:border-box; width:calc(50% - 4px); padding:4px; transform:scaleX(2)"),
    );
    let g = tree.geometry(frame, viewport).unwrap();
    // The width resolves against the body content area, inside 8px UA margins.
    assert_eq!(
        (g.content_width, g.client_width, g.offset_width, g.width),
        (296., 304., 308., 616.)
    );
    tree.set_attr(body, "style", Some("display:none"));
    assert!(tree.geometry(frame, viewport).is_none());
}

#[test]
fn scroll_offset_shifts_child_world_bounds_without_moving_offset_top() {
    let mut snapshot = Snapshot::blank();
    snapshot.nodes[3].children.push(4);
    snapshot.nodes.push(Node {
        kind: 1,
        name: "div".into(),
        parent: Some(3),
        attrs: vec![(
            "style".into(),
            "width:100px;height:100px;overflow:hidden".into(),
        )],
        children: vec![5],
        ..Node::default()
    });
    snapshot.nodes.push(Node {
        kind: 1,
        name: "div".into(),
        parent: Some(4),
        attrs: vec![("style".into(), "width:50px;height:200px".into())],
        ..Node::default()
    });
    let mut tree = Tree::default();
    let doc = tree.mount(snapshot);
    let body = tree.section(doc, false).unwrap();
    let scroller = tree.element(body).unwrap();
    let inner = tree.element(scroller).unwrap();
    let viewport = Some(Viewport {
        width: 800.,
        height: 600.,
    });

    let before = tree.geometry(inner, viewport).unwrap();
    let scroller_before = tree.geometry(scroller, viewport).unwrap();
    let v0 = tree.layout_version(doc);

    tree.set_scroll_offset(scroller, viewport, true, 50.0);
    let v1 = tree.layout_version(doc);
    assert!(v1 > v0);
    let after = tree.geometry(inner, viewport).unwrap();
    let scroller_after = tree.geometry(scroller, viewport).unwrap();
    assert_eq!(after.y, before.y - 50.0);
    assert_eq!(after.offset_top, before.offset_top);
    assert_eq!(scroller_after.scroll_height, scroller_before.scroll_height);
}
