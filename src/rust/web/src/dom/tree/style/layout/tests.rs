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
