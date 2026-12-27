use super::*;
use crate::dom::tree::{Document, LiveNode};
use flate2::read::ZlibDecoder;
use std::io::Read;

#[test]
fn export_saves_clipped_pixels_and_resize_discards_them() {
    let mut tree = Tree::default();
    let doc = tree.new_document(Document::default());
    let node = tree.allocate(LiveNode::new(doc, 1, "canvas", ""));
    tree.set_attr(node, "width", Some("3"));
    tree.set_attr(node, "height", Some("1"));
    tree.create_canvas_context(node, true);
    let blank = tree.canvas_data_url(node);
    assert_eq!(tree.external_bytes(), 0);
    tree.canvas_fill_style(node, "red", None).unwrap();
    tree.canvas_rect(node, false, [4., 1., -5., -1.]);
    let bitmap = tree.external_bytes();
    assert!(bitmap >= 12);
    tree.canvas_rect(node, true, [1., 0., 1., 1.]);
    tree.canvas_surface(node).unwrap().set_global_alpha(0.5);
    tree.canvas_fill_style(node, "blue", None).unwrap();
    tree.canvas_rect(node, false, [2., 0., 1., 1.]);
    let url = tree.canvas_data_url(node);
    let png = STANDARD
        .decode(url.strip_prefix("data:image/png;base64,").unwrap())
        .unwrap();
    let start = png.windows(4).position(|v| v == b"IDAT").unwrap() + 4;
    let mut row = vec![];
    ZlibDecoder::new(&png[start..])
        .read_to_end(&mut row)
        .unwrap();
    assert_eq!(row, [0, 255, 0, 0, 255, 0, 0, 0, 0, 128, 0, 128, 255]);
    assert_eq!(tree.external_bytes(), bitmap);
    tree.canvas_save(node);
    assert!(tree.external_bytes() > bitmap);
    tree.set_attr(node, "width", Some("3"));
    assert_eq!(tree.external_bytes(), 0);
    assert_eq!(tree.canvas_data_url(node), blank);
    tree.canvas_rect(node, false, [0., 0., 1., 1.]);
    assert_eq!(tree.external_bytes(), bitmap);
    tree.release_root(node);
    assert_eq!(tree.external_bytes(), 0);
    assert!(tree.canvas_surface(node).is_none());
}
