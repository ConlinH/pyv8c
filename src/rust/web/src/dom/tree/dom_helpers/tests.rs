use crate::dom::tree::Tree;
use crate::protocol::service::Argument;

#[test]
fn attr_nodes_sync_replace_and_reject_in_use() {
    let mut tree = Tree::default();
    let doc = tree.create_html_document(None);
    let el = tree
        .create(doc, "createElement", &[Argument::Text("div".into())])
        .unwrap();
    let el2 = tree
        .create(doc, "createElement", &[Argument::Text("span".into())])
        .unwrap();
    tree.set_attr(el, "id", Some("v1"));
    let a = tree.get_attr_node(el, "ID").unwrap();
    assert_eq!(tree[a].name, "id");
    assert_eq!(tree[a].text, "v1");
    assert_eq!(tree[a].owner_element, Some(el));
    tree.set_attr_node_value(a, "v2");
    assert_eq!(tree[el].attr("id"), Some("v2"));
    tree.set_attr(el, "id", Some("v3"));
    assert_eq!(tree[a].text, "v3");
    assert_eq!(
        tree.set_attr_node(el2, a).unwrap_err().name(),
        "InUseAttributeError"
    );
    assert_eq!(tree.set_attr_node(el, a).unwrap(), Some(a));
    let a2 = tree.create_attribute(doc, "ID").unwrap();
    let replaced = tree.set_attr_node(el, a2).unwrap();
    assert_eq!(replaced, Some(a));
    assert_eq!(tree[a].owner_element, None);
    assert_eq!(tree[a].text, "v3");
    assert_eq!(tree[a2].owner_element, Some(el));
    assert_eq!(
        tree.remove_attr_node(el, a).unwrap_err().name(),
        "NotFoundError"
    );
    let ns_a = tree
        .create_attribute_ns(doc, Some("http://example.com/ns"), "p:foo")
        .unwrap();
    tree.set_attr_node_value(ns_a, "nsv");
    assert_eq!(tree.set_attr_node(el, ns_a).unwrap(), None);
    assert_eq!(
        tree.get_attr_node_ns(el, Some("http://example.com/ns"), "foo"),
        Some(ns_a)
    );
    assert_eq!(
        tree.remove_named_item_ns(el, Some("http://example.com/ns"), "foo")
            .unwrap(),
        ns_a
    );
    assert_eq!(tree[ns_a].owner_element, None);
    assert_eq!(
        tree.create_attribute(doc, "a b").unwrap_err().name(),
        "InvalidCharacterError"
    );
}
