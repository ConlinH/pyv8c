//! One owner-local arena shared by all document mounts. No JS or V8 handles.
mod affine;
mod arena;
pub mod canvas;
mod collection;
mod create;
mod dom_helpers;
mod forms;
mod html;
mod mutation;
mod parser;
mod pattern;
pub mod range;
mod records;
mod resources;
mod selector;
mod shadow;
pub mod style;
pub mod svg;
mod xml;

use crate::{
    Action,
    primitives::exception::DomException,
    protocol::service::{Argument, Param, ResultValue, ResultValue::*},
};
use arena::{Arena, Document, LiveNode};
pub use arena::{CustomElementState, NodeId, NsAttr, ShadowMode, SlotAssignment};
pub use collection::{Collection, Filter};
pub use create::is_valid_custom_element_name;
pub use forms::{FormSubmitError, TextEdit, Validity};
pub use parser::Parser;
pub use records::{Mutation, MutationKind};
pub use resources::ResourceChange;
use std::collections::HashMap;
pub(crate) const HTML: &str = "http://www.w3.org/1999/xhtml";

pub fn signature(interface: &str, key: &str, action: Action) -> Option<&'static [Param]> {
    use Action::*;
    use Param::*;
    Some(match (interface, key, action) {
        ("HTMLCanvasElement", "height" | "width", Get) => &[],
        ("HTMLCanvasElement", "height" | "width", Set) => &[Index],
        ("HTMLCanvasElement", "getContext", Method) => &[String, CanvasOptions],
        ("DocumentFragment", "constructor", Construct) => &[],
        ("Text" | "Comment", "constructor", Construct) => &[OptionalString("")],
        ("Document", "title" | "dir", Set)
        | ("Element", "id" | "className", Set)
        | ("HTMLElement", "title" | "lang" | "dir", Set)
        | ("DOMTokenList", "value", Set) => &[String],
        ("Element", "innerHTML" | "outerHTML", Set) => &[HtmlNullToEmpty],
        ("Element", "insertAdjacentHTML", Method) => &[String, HtmlText],
        ("Element", "insertAdjacentText", Method) => &[String, String],
        ("Element", "insertAdjacentElement", Method) => &[String, Element],
        ("Element", "getAttributeNS" | "hasAttributeNS" | "removeAttributeNS", Method) => {
            &[NullableString, String]
        }
        ("Element", "setAttributeNS", Method) => &[NullableString, String, String],
        ("Node", "textContent" | "nodeValue", Set)
        | ("Node", "lookupNamespaceURI" | "lookupPrefix" | "isDefaultNamespace", Method) => {
            &[NullableString]
        }
        ("Node", "normalize", Method) => &[],
        ("Node", "isEqualNode", Method) => &[NullableNode],
        ("Node", "compareDocumentPosition", Method) => &[Node],
        ("DOMTokenList", "length" | "value", Get) | ("DOMTokenList", "toString", Method) => &[],
        ("DOMTokenList", "item", Method) => &[Index],
        ("DOMTokenList", "contains", Method) => &[String],
        ("DOMTokenList", "add" | "remove", Method) => &[Strings],
        ("DOMTokenList", "toggle", Method) => &[String, OptionalBool],
        ("DOMTokenList", "replace", Method) => &[String, String],
        ("CharacterData", "data", Set) => &[NullToEmpty],
        ("CharacterData", "substringData" | "deleteData", Method) => &[Index, Index],
        ("CharacterData", "appendData", Method) => &[String],
        ("CharacterData", "insertData", Method) => &[Index, String],
        ("CharacterData", "replaceData", Method) => &[Index, Index, String],
        ("Text", "splitText", Method) => &[Index],
        (
            "Document",
            "title" | "readyState" | "URL" | "documentURI" | "body" | "head" | "documentElement"
            | "doctype" | "implementation" | "currentScript" | "all" | "characterSet" | "charset"
            | "inputEncoding" | "contentType" | "compatMode" | "scrollingElement" | "scripts"
            | "forms" | "images" | "links" | "dir" | "activeElement",
            Get,
        )
        | ("HTMLElement", "title" | "lang" | "dir", Get)
        | (
            "Node",
            "textContent" | "nodeValue" | "parentNode" | "parentElement" | "nodeName" | "nodeType"
            | "ownerDocument" | "firstChild" | "lastChild" | "previousSibling" | "nextSibling"
            | "isConnected" | "childNodes" | "baseURI",
            Get,
        )
        | ("DocumentType", "name", Get)
        | ("CharacterData", "data" | "length", Get)
        | ("Text", "wholeText", Get)
        | (
            "Document" | "Element" | "DocumentFragment",
            "firstElementChild" | "lastElementChild" | "childElementCount" | "children",
            Get,
        )
        | ("Element" | "CharacterData", "previousElementSibling" | "nextElementSibling", Get)
        | (
            "Element",
            "id" | "className" | "tagName" | "localName" | "prefix" | "namespaceURI" | "innerHTML"
            | "outerHTML",
            Get,
        )
        | ("HTMLCollection" | "HTMLAllCollection" | "NodeList", "length", Get) => &[],
        ("HTMLCollection" | "NodeList", "item", Method) => &[Index],
        ("HTMLAllCollection", "item", Method) => &[OptionalIndexOrName],
        ("HTMLCollection" | "HTMLAllCollection", "namedItem", Method) => &[String],
        ("HTMLFormControlsCollection", "namedItem", Method) => &[String],
        ("HTMLOptionsCollection", "length", Get) => &[],
        ("HTMLOptionsCollection", "length", Set) => &[Index],
        ("HTMLOptionsCollection", "selectedIndex", Get) => &[],
        ("HTMLOptionsCollection", "selectedIndex", Set) => &[Long],
        ("HTMLOptionsCollection", "remove", Method) => &[Long],
        ("RadioNodeList", "value", Get) => &[],
        ("RadioNodeList", "value", Set) => &[String],
        ("Document" | "DocumentFragment", "getElementById", Method)
        | (
            "Document" | "Element" | "DocumentFragment",
            "querySelector" | "querySelectorAll",
            Method,
        )
        | (
            "Element",
            "matches" | "closest" | "getAttribute" | "hasAttribute" | "removeAttribute",
            Method,
        )
        | ("Document" | "Element", "getElementsByClassName" | "getElementsByTagName", Method)
        | ("Document", "createTextNode" | "createComment" | "getElementsByName", Method) => {
            &[String]
        }
        ("Document" | "Element", "getElementsByTagNameNS", Method) => &[NullableString, String],
        ("Document", "createElement", Method) => &[String, CreationOptions],
        ("Document", "createElementNS", Method) => &[NullableString, String, CreationOptions],
        ("Document", "createAttribute", Method) => &[String],
        ("Document", "createAttributeNS", Method) => &[NullableString, String],
        (
            "Attr",
            "name" | "localName" | "prefix" | "namespaceURI" | "ownerElement" | "specified"
            | "value",
            Get,
        ) => &[],
        ("Attr", "value", Set) => &[String],
        ("Element", "getAttributeNode", Method) => &[String],
        ("Element", "getAttributeNodeNS", Method) => &[NullableString, String],
        ("Element", "setAttributeNode" | "setAttributeNodeNS" | "removeAttributeNode", Method) => {
            &[Attr]
        }
        ("NamedNodeMap", "length", Get) => &[],
        ("NamedNodeMap", "item", Method) => &[Index],
        ("NamedNodeMap", "getNamedItem" | "removeNamedItem", Method) => &[String],
        ("NamedNodeMap", "getNamedItemNS" | "removeNamedItemNS", Method) => {
            &[NullableString, String]
        }
        ("NamedNodeMap", "setNamedItem" | "setNamedItemNS", Method) => &[Attr],
        ("DOMImplementation", "createHTMLDocument", Method) => &[OptionalText],
        ("Node", "appendChild" | "removeChild", Method) | ("Document", "adoptNode", Method) => {
            &[Node]
        }
        ("Node", "insertBefore", Method) => &[Node, NullableNode],
        ("Node", "replaceChild", Method) => &[Node, Node],
        ("Node", "cloneNode", Method) => &[DefaultFalse],
        ("Document", "importNode", Method) => &[Node, ImportOptions],
        ("Document", "createDocumentFragment", Method)
        | ("Node", "hasChildNodes", Method)
        | ("Element", "hasAttributes", Method)
        | ("Element" | "CharacterData" | "DocumentType", "remove", Method) => &[],
        (
            "Document" | "Element" | "DocumentFragment",
            "append" | "prepend" | "replaceChildren",
            Method,
        )
        | (
            "Element" | "CharacterData" | "DocumentType",
            "before" | "after" | "replaceWith",
            Method,
        ) => &[NodesOrStrings],
        ("Element", "setAttribute", Method) => &[String, String],
        ("Element", "toggleAttribute", Method) => &[String, OptionalBool],
        ("Node", "contains" | "isSameNode", Method) => &[NullableNode],
        ("Node", "getRootNode", Method) => &[BoolOptions {
            dictionary: "GetRootNodeOptions",
            field: "composed",
        }],
        (
            "ShadowRoot",
            "host" | "mode" | "delegatesFocus" | "slotAssignment" | "clonable" | "serializable"
            | "innerHTML" | "activeElement",
            Get,
        )
        | ("Element", "shadowRoot" | "slot" | "assignedSlot", Get)
        | ("Text", "assignedSlot", Get)
        | ("HTMLSlotElement", "name", Get) => &[],
        ("ShadowRoot", "innerHTML", Set) => &[HtmlNullToEmpty],
        ("Element", "slot", Set) | ("HTMLSlotElement", "name", Set) => &[String],
        _ => {
            return resources::signature(interface, key, action)
                .or_else(|| forms::signature(interface, key, action));
        }
    })
}

/// Behaviour differences verified against the two supported IDL archives.
/// Resolve once per plan; document replacement does not change these rules.
#[derive(Default, Clone, Copy)]
pub struct DomRules {
    pub hidden_collection_names: bool,
    pub trusted_label_forwarding: bool,
    offline_document_loading: bool,
    independent_option_disabledness: bool,
    compact_default_border: bool,
}
impl DomRules {
    pub fn for_chromium(version: &str) -> Self {
        let v145 = version.starts_with("145.");
        Self {
            hidden_collection_names: v145,
            trusted_label_forwarding: v145,
            offline_document_loading: v145,
            independent_option_disabledness: v145,
            compact_default_border: v145,
        }
    }
}

#[derive(Clone, Debug)]
pub enum CeReaction {
    Upgrade(NodeId),
    Connected(NodeId),
    Disconnected(NodeId),
    Adopted {
        node: NodeId,
        old_doc: NodeId,
        new_doc: NodeId,
    },
    AttributeChanged {
        node: NodeId,
        name: String,
        old_value: Option<String>,
        new_value: Option<String>,
    },
}

#[derive(Default)]
pub struct Tree {
    arena: Arena,
    documents: HashMap<NodeId, Document>,
    attr_nodes: HashMap<NodeId, Vec<NodeId>>,
    past_form_names: HashMap<NodeId, HashMap<String, NodeId>>,
    scroll_offsets: HashMap<NodeId, (f64, f64)>,
    canvases: HashMap<NodeId, canvas::Surface>,
    canvas_bytes: usize,
    media: style::Device,
    ranges: HashMap<u64, range::LiveRange>,
    selections: HashMap<NodeId, range::SelectionState>,
    node_iterators: HashMap<u64, range::LiveIterator>,
    pending: Vec<NodeId>,
    moved: Vec<NodeId>,
    slot_snapshots: HashMap<NodeId, Vec<NodeId>>,
    signal_slots: Vec<NodeId>,
    blurred: Vec<(NodeId, NodeId)>,
    collecting: bool,
    ce_collecting: bool,
    ce_events: Vec<CeReaction>,
    mutations: Vec<Mutation>,
    resources: Vec<ResourceChange>,
    structure: u64,
    attributes: u64,
    form_version: u64,
    rules: DomRules,
}
fn node(id: Option<NodeId>) -> ResultValue {
    id.map_or(Null, Node)
}
impl Tree {
    pub fn new(rules: DomRules) -> Self {
        Self {
            rules,
            ..Self::default()
        }
    }
    pub(super) fn bump_form_state(&mut self) {
        self.form_version = self.form_version.wrapping_add(1);
    }
    fn element(&self, id: NodeId) -> Option<NodeId> {
        self[id]
            .children
            .iter()
            .copied()
            .find(|&n| self[n].kind == 1)
    }
    fn section(&self, id: NodeId, head: bool) -> Option<NodeId> {
        let html = self.element(id)?;
        if self[html].name != "html" || self[html].namespace != HTML {
            return None;
        }
        self[html].children.iter().copied().find(|&n| {
            self[n].namespace == HTML
                && if head {
                    self[n].name == "head"
                } else {
                    matches!(self[n].name.as_str(), "body" | "frameset")
                }
        })
    }
    fn text_content(&self, id: NodeId) -> String {
        self.subtree(id)
            .filter(|&n| n == id || self[n].kind == 3)
            .map(|n| self[n].text.as_str())
            .collect()
    }
    fn title(&self, doc: NodeId) -> Option<NodeId> {
        self.subtree(doc)
            .find(|&i| self[i].name == "title" && self[i].namespace == HTML)
    }
    fn set_attr(&mut self, id: NodeId, name: &str, value: Option<&str>) {
        let index = self[id].attrs.iter().position(|(k, _)| k == name);
        if self.collecting && (index.is_some() || value.is_some()) {
            self.record(
                id,
                MutationKind::Attributes {
                    name: name.into(),
                    old_value: index.map(|i| self[id].attrs[i].1.clone()),
                },
            );
        }
        let old_value = index.map(|i| self[id].attrs[i].1.clone());
        let attrs = &mut self[id].attrs;
        match (index, value) {
            (Some(i), Some(v)) => {
                v.clone_into(&mut attrs[i].1);
                self.sync_attr_node(id, "", name, v);
            }
            (None, Some(v)) => attrs.push((name.into(), v.into())),
            (Some(i), None) => {
                attrs.remove(i);
                self.detach_attr_node(id, "", name);
            }
            (None, None) => return,
        }
        self.invalidate_style(id);
        if matches!(name, "width" | "height") {
            self.canvas_reset(id);
        }
        if name == "style" {
            self[id].inline = Default::default();
        } else if name == "type" && self[id].name == "style" {
            self.clear_stylesheet(id);
        }
        self.attributes = self.attributes.wrapping_add(1);
        self.form_attr_changed(id, name);
        self.resource_attr_changed(id, name);
        self.shadow_attr_changed(id, name);
        if self.ce_collecting && self[id].ce_state == CustomElementState::Custom {
            self.ce_events.push(CeReaction::AttributeChanged {
                node: id,
                name: name.to_owned(),
                old_value,
                new_value: value.map(str::to_owned),
            });
        }
    }
    fn attribute(&mut self, id: NodeId, key: &str, args: &[Argument]) -> Option<ResultValue> {
        let mut name = args.first()?.text()?.to_owned();
        if matches!(key, "setAttribute" | "toggleAttribute")
            && (name.is_empty()
                || name
                    .bytes()
                    .any(|b| b.is_ascii_whitespace() || matches!(b, 0 | b'/' | b'=' | b'>')))
        {
            return Some(Throw(DomException::new(
                format!(
                    "Failed to execute '{key}' on 'Element': '{name}' is not a valid attribute name."
                ),
                "InvalidCharacterError".into(),
            )));
        }
        if self[id].namespace == HTML {
            name.make_ascii_lowercase();
        }
        let old = self.attr_value_any(id, &name);
        let value = match key {
            "getAttribute" => return Some(old.map_or(Null, |s| Text(s.into()))),
            "hasAttribute" => return Some(Bool(old.is_some())),
            "removeAttribute" => {
                self.remove_attr_any(id, &name);
                return Some(Undefined);
            }
            "setAttribute" => Some(args.get(1)?.text()?),
            "toggleAttribute" => {
                let enabled = match args.get(1)? {
                    Argument::Missing => old.is_none(),
                    Argument::Bool(b) => *b,
                    _ => return None,
                };
                if old.is_some() != enabled {
                    self.set_attr(id, &name, enabled.then_some(""));
                }
                return Some(Bool(enabled));
            }
            _ => None,
        };
        self.set_attr(id, &name, value);
        Some(Undefined)
    }
    pub fn invoke(
        &mut self,
        id: NodeId,
        key: &str,
        write: bool,
        args: &[Argument],
    ) -> Option<ResultValue> {
        if !self.contains_id(id) {
            return None;
        }
        if write {
            self.invalidate_style(id);
        }
        let text = |i: usize| args.get(i)?.text();
        let n = &self[id];
        let attr = if key == "className" { "class" } else { key };
        let elements = || n.children.iter().copied().filter(|&c| self[c].kind == 1);
        let live = |filter| ResultValue::Collection(collection::Collection::new(id, filter));
        Some(match key {
            "width" | "height" if n.name == "canvas" && n.namespace == HTML => {
                return self.canvas_dimension(id, key, write, args);
            }
            "createElement"
            | "createElementNS"
            | "createTextNode"
            | "createComment"
            | "createDocumentFragment" => self.create(id, key, args).map_or_else(Throw, Node),
            "createAttribute" => self.create_attribute(id, text(0)?).map_or_else(Throw, Node),
            "createAttributeNS" => {
                let ns = match args.first()? {
                    Argument::Null => None,
                    Argument::Text(s) => Some(s.as_str()),
                    _ => return None,
                };
                self.create_attribute_ns(id, ns, text(1)?)
                    .map_or_else(Throw, Node)
            }
            "getAttributeNode" => node(self.get_attr_node(id, text(0)?)),
            "getAttributeNodeNS" => {
                let ns = match args.first()? {
                    Argument::Null => None,
                    Argument::Text(s) => Some(s.as_str()),
                    _ => return None,
                };
                node(self.get_attr_node_ns(id, ns, text(1)?))
            }
            "setAttributeNode" | "setAttributeNodeNS" => {
                let Argument::Node(attr_id) = *args.first()? else {
                    return None;
                };
                self.set_attr_node(id, attr_id).map_or_else(Throw, node)
            }
            "removeAttributeNode" => {
                let Argument::Node(attr_id) = *args.first()? else {
                    return None;
                };
                self.remove_attr_node(id, attr_id).map_or_else(Throw, Node)
            }
            "ownerElement" if n.kind == 2 => node(n.owner_element),
            "specified" if n.kind == 2 => Bool(true),
            "value" if n.kind == 2 && write => {
                self.set_attr_node_value(id, text(0).unwrap_or_default());
                Undefined
            }
            "value" if n.kind == 2 => Text(n.text.clone()),
            "name" if n.kind == 2 => Text(n.qualified()),
            "implementation" => Implementation(id),
            "activeElement" if n.kind == 9 => node(self.active_element(id)),
            "remove" if n.kind == 1 && n.namespace == HTML && n.name == "select" => {
                if let Some(&Argument::Index(index)) = args.first() {
                    self.select_remove_index(id, index as i32);
                    Undefined
                } else {
                    self.mutate(id, "remove", &[]).unwrap_or_else(Throw)
                }
            }
            "appendChild" | "insertBefore" | "replaceChild" | "removeChild" | "remove"
            | "before" | "after" | "replaceWith" | "append" | "prepend" | "replaceChildren"
            | "adoptNode" | "importNode" | "cloneNode" => {
                self.mutate(id, key, args).unwrap_or_else(Throw)
            }
            "querySelector" | "querySelectorAll" | "matches" | "closest" => {
                match selector::query(self, id, key, text(0)?) {
                    Err(e) => Throw(e),
                    Ok(v) if key == "matches" => Bool(!v.is_empty()),
                    Ok(v) if key == "querySelectorAll" => {
                        ResultValue::Collection(collection::Collection::snapshot(id, v))
                    }
                    Ok(v) => node(v.first().copied()),
                }
            }
            "all" => live(Filter::All),
            "getElementsByName" => live(Filter::Name(text(0)?.into())),
            "getElementsByTagName" => live(Filter::Tag(text(0)?.into())),
            "getElementsByTagNameNS" => live(Filter::Namespace(
                text(0).unwrap_or_default().into(),
                text(1)?.into(),
            )),
            "getElementsByClassName" => live(Filter::Classes(
                text(0)?
                    .split_ascii_whitespace()
                    .map(str::to_owned)
                    .collect(),
            )),
            "scripts" if n.kind == 9 => live(Filter::Scripts),
            "forms" if n.kind == 9 => live(Filter::Forms),
            "images" if n.kind == 9 => live(Filter::Images),
            "links" if n.kind == 9 => live(Filter::Links),
            "children" => live(Filter::Children),
            "childNodes" => live(Filter::ChildNodes),
            "normalize" => {
                self.node_normalize(id);
                Undefined
            }
            "isEqualNode" => match args.first()? {
                Argument::Node(other) => Bool(self.node_is_equal(id, *other)),
                Argument::Null => Bool(false),
                _ => return None,
            },
            "compareDocumentPosition" => {
                let Argument::Node(other) = *args.first()? else {
                    return None;
                };
                Number(f64::from(self.node_compare_position(id, other)))
            }
            "lookupNamespaceURI" => {
                let prefix = match args.first()? {
                    Argument::Null => None,
                    Argument::Text(s) => Some(s.as_str()),
                    _ => return None,
                };
                self.lookup_namespace_uri(id, prefix).map_or(Null, Text)
            }
            "lookupPrefix" => {
                let ns = match args.first()? {
                    Argument::Null => None,
                    Argument::Text(s) => Some(s.as_str()),
                    _ => return None,
                };
                self.lookup_prefix(id, ns).map_or(Null, Text)
            }
            "isDefaultNamespace" => {
                let ns = match args.first()? {
                    Argument::Null => None,
                    Argument::Text(s) => Some(s.as_str()),
                    _ => return None,
                };
                Bool(self.is_default_namespace(id, ns))
            }
            "innerHTML" if !write => Text(html::serialize_inner_html(self, id)),
            "outerHTML" if !write => Text(html::serialize_outer_html(self, id)),
            "innerHTML" if write => {
                let doc = n.document;
                let source = text(0)?;
                let nodes = html::parse_html_fragment(self, doc, Some(id), source);
                self.splice_children(id, 0, self[id].children.len(), &nodes);
                Undefined
            }
            "outerHTML" if write => {
                let Some(parent) = n.parent else {
                    return Some(Undefined);
                };
                if self[parent].kind == 9 {
                    return Some(Throw(DomException::new(
                        "Failed to set the 'outerHTML' property on 'Element': This element's parent is of type '#document'.".into(),
                        "NoModificationAllowedError".into(),
                    )));
                }
                let doc = n.document;
                let pos = n.position;
                let source = text(0)?;
                let nodes = html::parse_html_fragment(self, doc, Some(parent), source);
                self.splice_children(parent, pos, 1, &nodes);
                Undefined
            }
            "insertAdjacentHTML" => {
                let pos = text(0)?;
                let source = text(1)?;
                let doc = n.document;
                match pos.to_ascii_lowercase().as_str() {
                    "beforebegin" | "afterend" => {
                        let Some(parent) = n.parent else {
                            return Some(Throw(DomException::new(
                                "Failed to execute 'insertAdjacentHTML' on 'Element': The element has no parent.".into(),
                                "NoModificationAllowedError".into(),
                            )));
                        };
                        if self[parent].kind == 9 {
                            return Some(Throw(DomException::new(
                                "Failed to execute 'insertAdjacentHTML' on 'Element': The element's parent is a Document.".into(),
                                "NoModificationAllowedError".into(),
                            )));
                        }
                        let insert_at = if pos.eq_ignore_ascii_case("beforebegin") {
                            n.position
                        } else {
                            n.position + 1
                        };
                        let nodes = html::parse_html_fragment(self, doc, Some(parent), source);
                        self.splice_children(parent, insert_at, 0, &nodes);
                    }
                    "afterbegin" => {
                        let nodes = html::parse_html_fragment(self, doc, Some(id), source);
                        self.splice_children(id, 0, 0, &nodes);
                    }
                    "beforeend" => {
                        let insert_at = n.children.len();
                        let nodes = html::parse_html_fragment(self, doc, Some(id), source);
                        self.splice_children(id, insert_at, 0, &nodes);
                    }
                    _ => {
                        return Some(Throw(DomException::new(
                            format!(
                                "Failed to execute 'insertAdjacentHTML' on 'Element': The value provided ('{pos}') is not one of 'beforeBegin', 'afterBegin', 'beforeEnd', or 'afterEnd'."
                            ),
                            "SyntaxError".into(),
                        )));
                    }
                }
                Undefined
            }
            "insertAdjacentElement" => {
                let pos = text(0)?.to_owned();
                let Argument::Node(target) = *args.get(1)? else {
                    return None;
                };
                match self.insert_adjacent_node(id, &pos, target, "insertAdjacentElement") {
                    Ok(inserted) => node(inserted),
                    Err(e) => Throw(e),
                }
            }
            "insertAdjacentText" => {
                let pos = text(0)?.to_owned();
                let data = text(1)?.to_owned();
                let doc = n.document;
                let text_node = self.alloc_text(doc, &data);
                if let Err(e) = self.insert_adjacent_node(id, &pos, text_node, "insertAdjacentText")
                {
                    return Some(Throw(e));
                }
                Undefined
            }
            "getAttributeNS" | "hasAttributeNS" | "setAttributeNS" | "removeAttributeNS" => {
                return self.attr_ns_invoke(id, key, args);
            }
            "characterSet" | "charset" | "inputEncoding" if n.kind == 9 => Text("UTF-8".into()),
            "contentType" if n.kind == 9 => Text(
                self.documents
                    .get(&id)
                    .map(|d| {
                        if d.content_type.is_empty() {
                            "text/html"
                        } else {
                            d.content_type.as_str()
                        }
                    })
                    .unwrap_or("text/html")
                    .into(),
            ),
            "compatMode" if n.kind == 9 => Text(
                if self.documents.get(&id).is_some_and(|d| d.is_xml)
                    || n.children.iter().any(|&c| self[c].kind == 10)
                {
                    "CSS1Compat"
                } else {
                    "BackCompat"
                }
                .into(),
            ),
            "scrollingElement" if n.kind == 9 => {
                if n.children.iter().any(|&c| self[c].kind == 10) {
                    node(self.element(id))
                } else {
                    node(self.section(id, false))
                }
            }
            "dir" if n.kind == 9 && write => {
                if let Some(html_el) = self.element(id) {
                    self.set_attr(html_el, "dir", Some(text(0)?));
                }
                Undefined
            }
            "dir" if n.kind == 9 => Text(
                self.element(id)
                    .and_then(|el| self[el].attr("dir"))
                    .map(|raw| match raw.to_ascii_lowercase().as_str() {
                        "ltr" => "ltr",
                        "rtl" => "rtl",
                        "auto" => "auto",
                        _ => "",
                    })
                    .unwrap_or_default()
                    .into(),
            ),
            "title" if n.kind == 1 && write => {
                self.set_attr(id, "title", Some(text(0)?));
                Undefined
            }
            "title" if n.kind == 1 => Text(n.attr("title").unwrap_or_default().into()),
            "lang" if n.kind == 1 && write => {
                self.set_attr(id, "lang", Some(text(0)?));
                Undefined
            }
            "lang" if n.kind == 1 => Text(n.attr("lang").unwrap_or_default().into()),
            "dir" if n.kind == 1 && write => {
                self.set_attr(id, "dir", Some(text(0)?));
                Undefined
            }
            "dir" if n.kind == 1 => Text(
                n.attr("dir")
                    .map(|raw| match raw.to_ascii_lowercase().as_str() {
                        "ltr" => "ltr",
                        "rtl" => "rtl",
                        "auto" => "auto",
                        _ => "",
                    })
                    .unwrap_or_default()
                    .into(),
            ),
            "contains" | "isSameNode" => {
                let Argument::Node(other) = *args.first()? else {
                    return Some(Bool(false));
                };
                Bool(
                    other == id
                        || key == "contains"
                            && std::iter::successors(self[other].parent, |&p| self[p].parent)
                                .any(|p| p == id),
                )
            }
            "getRootNode" => {
                let composed = matches!(
                    args.first(),
                    Some(Argument::Bool(true) | Argument::BoolField(true))
                );
                Node(if composed {
                    self.shadow_including_root(id)
                } else {
                    self.root(id)
                })
            }
            "isConnected" => Bool(self.connected(id)),
            "baseURI" => Text(self.base_uri(id)),
            "currentScript" => node(
                self.documents
                    .get(&id)?
                    .current_script
                    .filter(|&script| self.contains_id(script)),
            ),
            "hasChildNodes" => Bool(!n.children.is_empty()),
            "hasAttributes" => Bool(!n.attrs.is_empty() || !n.ns_attrs.is_empty()),
            "setAttribute" | "toggleAttribute" | "removeAttribute" | "getAttribute"
            | "hasAttribute" => return self.attribute(id, key, args),
            "title" if write => {
                let title = if let Some(title) = self.title(id) {
                    title
                } else if let Some(head) = self.section(id, true) {
                    let t = self.allocate(LiveNode::new(id, 1, "title", ""));
                    self.mutate(head, "appendChild", &[Argument::Node(t)])
                        .ok()?;
                    t
                } else {
                    return Some(Undefined);
                };
                self.replace_text(title, text(0)?);
                Undefined
            }
            "title" => Text(
                self.title(id)
                    .map(|t| {
                        self.text_content(t)
                            .split_ascii_whitespace()
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .unwrap_or_default(),
            ),
            "URL" | "documentURI" => Text(self.documents.get(&id)?.url.clone()),
            "readyState" => {
                Text(["loading", "interactive", "complete"][self.documents.get(&id)?.ready].into())
            }
            "body" | "head" => node(self.section(id, key == "head")),
            "documentElement" => node(self.element(id)),
            "doctype" => node(n.children.iter().copied().find(|&c| self[c].kind == 10)),
            "getElementById" => {
                let name = text(0)?;
                if name.is_empty() {
                    Null
                } else {
                    node(
                        self.subtree(id)
                            .skip(1)
                            .find(|&c| self[c].attr("id") == Some(name)),
                    )
                }
            }
            "textContent" | "nodeValue" | "data" if write => {
                if n.kind == 2 {
                    self.set_attr_node_value(id, text(0).unwrap_or_default());
                } else if key == "textContent" || matches!(n.kind, 3 | 8) {
                    self.replace_text(id, text(0).unwrap_or_default());
                }
                Undefined
            }
            "textContent" if matches!(n.kind, 9 | 10) => Null,
            "textContent" if n.kind == 2 => Text(n.text.clone()),
            "textContent" => Text(self.text_content(id)),
            "data" | "nodeValue" if matches!(n.kind, 2 | 3 | 8) => Text(n.text.clone()),
            "substringData" if matches!(n.kind, 3 | 7 | 8) => {
                let (Some(Argument::Index(offset)), Some(Argument::Index(count))) =
                    (args.first(), args.get(1))
                else {
                    return None;
                };
                self.substring_data(id, *offset, *count)
                    .map_or_else(Throw, Text)
            }
            "appendData" if matches!(n.kind, 3 | 7 | 8) => {
                let data = text(0)?;
                let len = self.node_length(id);
                let _ = self.replace_data(id, len, 0, data);
                Undefined
            }
            "insertData" if matches!(n.kind, 3 | 7 | 8) => {
                let Some(Argument::Index(offset)) = args.first() else {
                    return None;
                };
                let data = text(1)?;
                self.replace_data(id, *offset, 0, data)
                    .map_or_else(Throw, |()| Undefined)
            }
            "deleteData" if matches!(n.kind, 3 | 7 | 8) => {
                let (Some(Argument::Index(offset)), Some(Argument::Index(count))) =
                    (args.first(), args.get(1))
                else {
                    return None;
                };
                self.replace_data(id, *offset, *count, "")
                    .map_or_else(Throw, |()| Undefined)
            }
            "replaceData" if matches!(n.kind, 3 | 7 | 8) => {
                let (Some(Argument::Index(offset)), Some(Argument::Index(count))) =
                    (args.first(), args.get(1))
                else {
                    return None;
                };
                let data = text(2)?;
                self.replace_data(id, *offset, *count, data)
                    .map_or_else(Throw, |()| Undefined)
            }
            "splitText" if n.kind == 3 => {
                let Some(Argument::Index(offset)) = args.first() else {
                    return None;
                };
                self.split_text(id, *offset).map_or_else(Throw, Node)
            }
            "wholeText" if n.kind == 3 => Text(self.whole_text(id)),
            "nodeValue" => Null,
            "length" if matches!(n.kind, 3 | 8) => Number(n.text.encode_utf16().count() as f64),
            "nodeType" => Number(n.kind.into()),
            "nodeName" | "tagName" if n.kind == 1 => Text(if n.namespace == HTML {
                n.qualified().to_ascii_uppercase()
            } else {
                n.qualified()
            }),
            "nodeName" if n.kind == 2 => Text(n.qualified()),
            "nodeName" | "localName" => Text(n.name.clone()),
            "name" if n.kind == 10 => Text(n.name.clone()),
            "namespaceURI" if n.namespace.is_empty() => Null,
            "namespaceURI" => Text(n.namespace.clone()),
            "prefix" => n.prefix.clone().map_or(Null, Text),
            "parentNode" => node(n.parent),
            "parentElement" => node(n.parent.filter(|&p| self[p].kind == 1)),
            "ownerDocument" => node((n.kind != 9).then_some(n.document)),
            "firstChild" => node(n.children.first().copied()),
            "lastChild" => node(n.children.last().copied()),
            "firstElementChild" => node(elements().next()),
            "lastElementChild" => node(elements().next_back()),
            "childElementCount" => Number(elements().count() as f64),
            "nextSibling" | "previousSibling" | "nextElementSibling" | "previousElementSibling" => {
                let Some(parent) = n.parent else {
                    return Some(Null);
                };
                let siblings = &self[parent].children;
                let accept = |&other: &NodeId| !key.contains("Element") || self[other].kind == 1;
                node(if key.starts_with("next") {
                    siblings[n.position + 1..].iter().copied().find(accept)
                } else {
                    siblings[..n.position].iter().rev().copied().find(accept)
                })
            }
            "id" | "className" if write => {
                self.set_attr(id, attr, Some(text(0)?));
                Undefined
            }
            "id" | "className" => Text(n.attr(attr).unwrap_or_default().into()),
            _ if self.is_shadow_root(id)
                || matches!(key, "shadowRoot" | "slot" | "assignedSlot")
                || (self.is_slot(id) && key == "name") =>
            {
                return self.shadow_property(id, key, write, args);
            }
            "name" if matches!(n.name.as_str(), "img" | "embed" | "object") => {
                return self.resource_property(id, key, write, args);
            }
            _ if n.name == "a" => return self.anchor_property(id, key, write, args),
            _ if matches!(
                n.name.as_str(),
                "script" | "iframe" | "base" | "link" | "style" | "meta"
            ) =>
            {
                return self.resource_property(id, key, write, args);
            }
            _ => return self.form(id, key, write, args),
        })
    }

    pub fn set_ce_collecting(&mut self, enabled: bool) {
        self.ce_collecting = enabled;
    }
    pub fn parse_from_string(&mut self, url: String, source: &str, mime: &str) -> NodeId {
        if mime == "text/html" {
            html::parse_html_document(self, url, source)
        } else {
            xml::parse_xml_document(self, url, source, mime)
        }
    }
    pub fn serialize_to_xml(&self, node: NodeId) -> String {
        xml::serialize_xml(self, node)
    }
    pub fn query_selector_first(
        &self,
        doc: NodeId,
        selector: &str,
    ) -> Result<Option<NodeId>, DomException> {
        Ok(selector::query(self, doc, "querySelector", selector)?
            .into_iter()
            .next())
    }
    pub fn focused_node(&self, doc: NodeId) -> Option<NodeId> {
        self.documents
            .get(&doc)?
            .focused_node
            .filter(|&id| self.contains_id(id) && self.connected(id))
    }
    pub fn take_blurred(&mut self) -> Vec<(NodeId, NodeId)> {
        std::mem::take(&mut self.blurred)
    }
    pub fn set_focus(&mut self, doc: NodeId, target: Option<NodeId>) -> Option<NodeId> {
        let state = self.documents.get_mut(&doc)?;
        let prev = state.focused_node;
        state.focused_node = target;
        prev.filter(|&id| self.contains_id(id))
    }
    pub fn set_hover_nodes(&mut self, doc: NodeId, nodes: Vec<NodeId>) {
        if let Some(state) = self.documents.get_mut(&doc) {
            state.hover_nodes = nodes;
        }
    }
    pub fn set_active_nodes(&mut self, doc: NodeId, nodes: Vec<NodeId>) {
        if let Some(state) = self.documents.get_mut(&doc) {
            state.active_nodes = nodes;
        }
    }
    pub fn is_hovered(&self, id: NodeId) -> bool {
        self.documents
            .get(&self[id].document)
            .is_some_and(|d| d.hover_nodes.contains(&id))
    }
    pub fn is_active(&self, id: NodeId) -> bool {
        self.documents
            .get(&self[id].document)
            .is_some_and(|d| d.active_nodes.contains(&id))
    }
    pub fn is_focused(&self, id: NodeId) -> bool {
        self.focused_node(self[id].document) == Some(id)
    }
    pub fn is_focus_within(&self, id: NodeId) -> bool {
        let Some(focused) = self.focused_node(self[id].document) else {
            return false;
        };
        self.is_shadow_including_inclusive_ancestor(id, focused)
    }
    pub fn active_element(&self, scope: NodeId) -> Option<NodeId> {
        let doc = self[scope].document;
        let focused = self.focused_node(doc);
        if self.is_shadow_root(scope) {
            let f = focused?;
            return self
                .is_shadow_including_inclusive_ancestor(scope, f)
                .then(|| self.retarget_node(f, scope));
        }
        if let Some(f) = focused {
            return Some(self.retarget_node(f, scope));
        }
        self.section(doc, false).or_else(|| self.element(doc))
    }
    pub fn is_focusable(&mut self, id: NodeId, viewport: Option<style::Viewport>) -> bool {
        if !self.contains_id(id) || !self.connected(id) {
            return false;
        }
        let (kind, is_html, tag, has_href, has_tabindex, disabled) = {
            let n = &self[id];
            (
                n.kind,
                n.namespace == HTML,
                n.name.clone(),
                n.attr("href").is_some(),
                n.attr("tabindex")
                    .is_some_and(|t| t.trim().parse::<i32>().is_ok()),
                self.is_disabled_control(id),
            )
        };
        if kind != 1 || !is_html || disabled {
            return false;
        }
        let inherently_focusable = match tag.as_str() {
            "input" => self.input_type(id) != "hidden",
            "textarea" | "select" | "button" | "iframe" => true,
            "a" | "area" => has_href,
            _ => false,
        };
        if !inherently_focusable && !has_tabindex {
            return false;
        }
        if let Some(disp) = self.computed_style_prop(id, viewport, "display")
            && disp == "none"
        {
            return false;
        }
        if let Some(vis) = self.computed_style_prop(id, viewport, "visibility")
            && matches!(vis.as_str(), "hidden" | "collapse")
        {
            return false;
        }
        true
    }
    pub fn focusable_ancestor(
        &mut self,
        id: NodeId,
        viewport: Option<style::Viewport>,
    ) -> Option<NodeId> {
        self.shadow_including_ancestors(id)
            .into_iter()
            .find(|&cand| self.is_focusable(cand, viewport))
    }
    pub fn take_ce_events(&mut self) -> Vec<CeReaction> {
        std::mem::take(&mut self.ce_events)
    }
    pub fn set_ce_state(&mut self, id: NodeId, state: CustomElementState, def: Option<u64>) {
        if self.contains_id(id) {
            self[id].ce_state = state;
            self[id].ce_def = def;
            self.invalidate_style(id);
        }
    }
    pub fn set_failed_unknown(&mut self, id: NodeId) {
        if self.contains_id(id) {
            self[id].ce_state = CustomElementState::Failed;
            self[id].failed_unknown = true;
        }
    }
    pub(super) fn was_connected_parent(&self, parent: NodeId) -> bool {
        self.connected(parent)
    }
    pub(super) fn record_ce_connected(&mut self, added: &[NodeId]) {
        if !self.ce_collecting {
            return;
        }
        let mut nodes = Vec::new();
        for &root in added {
            for id in self.shadow_including_subtree(root) {
                if self[id].kind == 1 {
                    match self[id].ce_state {
                        CustomElementState::Undefined => nodes.push(CeReaction::Upgrade(id)),
                        CustomElementState::Custom => nodes.push(CeReaction::Connected(id)),
                        _ => {}
                    }
                }
            }
        }
        self.ce_events.extend(nodes);
    }
    pub(super) fn record_ce_disconnected(&mut self, removed: &[NodeId]) {
        if !self.ce_collecting {
            return;
        }
        let mut nodes = Vec::new();
        for &root in removed {
            for id in self.shadow_including_subtree(root) {
                if self[id].kind == 1 && self[id].ce_state == CustomElementState::Custom {
                    nodes.push(CeReaction::Disconnected(id));
                }
            }
        }
        self.ce_events.extend(nodes);
    }
    pub(super) fn record_ce_adopted(&mut self, root: NodeId, old_doc: NodeId, new_doc: NodeId) {
        if !self.ce_collecting {
            return;
        }
        let mut nodes = Vec::new();
        for id in self.shadow_including_subtree(root) {
            if self[id].kind == 1 && self[id].ce_state == CustomElementState::Custom {
                nodes.push(CeReaction::Adopted {
                    node: id,
                    old_doc,
                    new_doc,
                });
            }
        }
        self.ce_events.extend(nodes);
    }
    pub fn selector_matches(&self, root: NodeId, source: &str) -> Result<bool, DomException> {
        selector::query(self, root, "querySelector", source).map(|v| !v.is_empty())
    }
    pub fn attr_nodes_of(&self, elem: NodeId) -> &[NodeId] {
        self.attr_nodes.get(&elem).map_or(&[], Vec::as_slice)
    }
    pub fn file_list_gen(&self, elem: NodeId) -> u64 {
        self[elem].form.as_ref().map_or(0, |f| f.file_list_gen)
    }
    pub fn scroll_offset(
        &mut self,
        node: NodeId,
        viewport: Option<style::Viewport>,
        vertical: bool,
    ) -> f64 {
        if !self.contains_id(node) || !self.connected(node) {
            return 0.0;
        }
        let max_scroll = self.max_scroll(node, viewport, vertical);
        let Some(&(sx, sy)) = self.scroll_offsets.get(&node) else {
            return 0.0;
        };
        let cur = if vertical { sy } else { sx };
        cur.clamp(0.0, max_scroll)
    }
    pub fn set_scroll_offset(
        &mut self,
        node: NodeId,
        viewport: Option<style::Viewport>,
        vertical: bool,
        value: f64,
    ) {
        if !self.contains_id(node) || !self.connected(node) {
            return;
        }
        let max_scroll = self.max_scroll(node, viewport, vertical);
        let clamped = if value.is_finite() {
            value.clamp(0.0, max_scroll)
        } else {
            0.0
        };
        let entry = self.scroll_offsets.entry(node).or_insert((0.0, 0.0));
        let changed = if vertical {
            let prev = entry.1;
            entry.1 = clamped;
            prev != clamped
        } else {
            let prev = entry.0;
            entry.0 = clamped;
            prev != clamped
        };
        if changed {
            let doc = self[node].document;
            self.clear_layout(doc);
        }
    }
    pub fn wheel_scroll(
        &mut self,
        target: NodeId,
        viewport: Option<style::Viewport>,
        delta_x: f64,
        delta_y: f64,
    ) -> Option<NodeId> {
        if !self.contains_id(target) || !self.connected(target) {
            return None;
        }
        let dx = if delta_x.is_finite() { delta_x } else { 0.0 };
        let dy = if delta_y.is_finite() { delta_y } else { 0.0 };
        if dx == 0.0 && dy == 0.0 {
            return None;
        }
        for node in self.shadow_including_ancestors(target) {
            if self[node].kind != 1 {
                continue;
            }
            let max_x = self.max_scroll(node, viewport, false);
            let max_y = self.max_scroll(node, viewport, true);
            if max_x <= 0.0 && max_y <= 0.0 {
                continue;
            }
            let (cur_x, cur_y) = self
                .scroll_offsets
                .get(&node)
                .copied()
                .unwrap_or((0.0, 0.0));
            let next_x = (cur_x + dx).clamp(0.0, max_x);
            let next_y = (cur_y + dy).clamp(0.0, max_y);
            let moved_x = dx != 0.0 && next_x != cur_x;
            let moved_y = dy != 0.0 && next_y != cur_y;
            if moved_x || moved_y {
                if moved_x {
                    self.set_scroll_offset(node, viewport, false, next_x);
                }
                if moved_y {
                    self.set_scroll_offset(node, viewport, true, next_y);
                }
                return Some(node);
            }
        }
        None
    }
    fn max_scroll(
        &mut self,
        node: NodeId,
        viewport: Option<style::Viewport>,
        vertical: bool,
    ) -> f64 {
        let Some(overflow_ok) = self.is_scroll_container(node, viewport, vertical) else {
            return 0.0;
        };
        if !overflow_ok {
            return 0.0;
        }
        let Some(geom) = self.geometry(node, viewport) else {
            return 0.0;
        };
        let (scroll_dim, client_dim) = if vertical {
            (geom.scroll_height, geom.client_height)
        } else {
            (geom.scroll_width, geom.client_width)
        };
        f64::from((scroll_dim - client_dim).round().max(0.0))
    }
}
