//! One owner-local arena shared by all document mounts. No JS or V8 handles.
mod affine;
mod arena;
pub mod canvas;
mod collection;
mod create;
mod forms;
mod mutation;
mod parser;
mod records;
mod resources;
mod selector;
pub mod style;
pub mod svg;

use crate::{
    Action,
    exception::DomException,
    service::{Argument, Param, ResultValue, ResultValue::*},
};
pub use arena::NodeId;
use arena::{Arena, Document, LiveNode};
pub use collection::{Collection, Filter};
pub use parser::Parser;
pub use records::{Mutation, MutationKind};
pub use resources::ResourceChange;
use std::collections::HashMap;
const HTML: &str = "http://www.w3.org/1999/xhtml";

pub fn signature(interface: &str, key: &str, action: Action) -> Option<&'static [Param]> {
    use Action::*;
    use Param::*;
    Some(match (interface, key, action) {
        ("HTMLCanvasElement", "height" | "width", Get) => &[],
        ("HTMLCanvasElement", "height" | "width", Set) => &[Index],
        ("HTMLCanvasElement", "getContext", Method) => &[String, CanvasOptions],
        ("DocumentFragment", "constructor", Construct) => &[],
        ("Text" | "Comment", "constructor", Construct) => &[OptionalString("")],
        ("Document", "title", Set) | ("Element", "id" | "className", Set) => &[String],
        ("Node", "textContent" | "nodeValue", Set) => &[NullableString],
        ("CharacterData", "data", Set) => &[NullToEmpty],
        (
            "Document",
            "title" | "readyState" | "URL" | "documentURI" | "body" | "head" | "documentElement"
            | "doctype" | "implementation" | "currentScript" | "all",
            Get,
        )
        | (
            "Node",
            "textContent" | "nodeValue" | "parentNode" | "parentElement" | "nodeName" | "nodeType"
            | "ownerDocument" | "firstChild" | "lastChild" | "previousSibling" | "nextSibling"
            | "isConnected" | "childNodes" | "baseURI",
            Get,
        )
        | ("DocumentType", "name", Get)
        | ("CharacterData", "data" | "length", Get)
        | (
            "Document" | "Element" | "DocumentFragment",
            "firstElementChild" | "lastElementChild" | "childElementCount" | "children",
            Get,
        )
        | ("Element" | "CharacterData", "previousElementSibling" | "nextElementSibling", Get)
        | (
            "Element",
            "id" | "className" | "tagName" | "localName" | "prefix" | "namespaceURI",
            Get,
        )
        | ("HTMLCollection" | "HTMLAllCollection" | "NodeList", "length", Get) => &[],
        ("HTMLCollection" | "NodeList", "item", Method) => &[Index],
        ("HTMLAllCollection", "item", Method) => &[OptionalIndexOrName],
        ("HTMLCollection" | "HTMLAllCollection", "namedItem", Method) => &[String],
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
    offline_document_loading: bool,
    independent_option_disabledness: bool,
    compact_default_border: bool,
}
impl DomRules {
    pub fn for_chromium(version: &str) -> Self {
        let v145 = version.starts_with("145.");
        Self {
            hidden_collection_names: v145,
            offline_document_loading: v145,
            independent_option_disabledness: v145,
            compact_default_border: v145,
        }
    }
}

#[derive(Default)]
pub struct Tree {
    arena: Arena,
    documents: HashMap<NodeId, Document>,
    canvases: HashMap<NodeId, canvas::Surface>,
    canvas_bytes: usize,
    media: style::Device,
    pending: Vec<NodeId>,
    moved: Vec<NodeId>,
    collecting: bool,
    mutations: Vec<Mutation>,
    resources: Vec<ResourceChange>,
    structure: u64,
    attributes: u64,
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
        let attrs = &mut self[id].attrs;
        match (index, value) {
            (Some(i), Some(v)) => v.clone_into(&mut attrs[i].1),
            (None, Some(v)) => attrs.push((name.into(), v.into())),
            (Some(i), None) => {
                attrs.remove(i);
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
        let old = self[id].attr(&name);
        let value = match key {
            "getAttribute" => return Some(old.map_or(Null, |s| Text(s.into()))),
            "hasAttribute" => return Some(Bool(old.is_some())),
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
            "implementation" => Implementation(id),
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
            "children" => live(Filter::Children),
            "childNodes" => live(Filter::ChildNodes),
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
            "getRootNode" => Node(self.root(id)),
            "isConnected" => Bool(self.connected(id)),
            "baseURI" => Text(self.base_uri(id)),
            "currentScript" => node(
                self.documents
                    .get(&id)?
                    .current_script
                    .filter(|&script| self.contains_id(script)),
            ),
            "hasChildNodes" => Bool(!n.children.is_empty()),
            "hasAttributes" => Bool(!n.attrs.is_empty()),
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
                if key == "textContent" || matches!(n.kind, 3 | 8) {
                    self.replace_text(id, text(0).unwrap_or_default());
                }
                Undefined
            }
            "textContent" if matches!(n.kind, 9 | 10) => Null,
            "textContent" => Text(self.text_content(id)),
            "data" | "nodeValue" if matches!(n.kind, 3 | 8) => Text(n.text.clone()),
            "nodeValue" => Null,
            "length" => Number(n.text.encode_utf16().count() as f64),
            "nodeType" => Number(n.kind.into()),
            "nodeName" | "tagName" if n.kind == 1 => Text(if n.namespace == HTML {
                n.qualified().to_ascii_uppercase()
            } else {
                n.qualified()
            }),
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
            _ if matches!(
                n.name.as_str(),
                "script" | "iframe" | "base" | "link" | "style"
            ) =>
            {
                return self.resource_property(id, key, write, args);
            }
            _ => return self.form(id, key, write, args),
        })
    }
}
