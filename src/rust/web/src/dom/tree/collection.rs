//! Live views are invalidated by structure and (for class/name queries) attribute
//! changes. A static result owns only stable IDs, never copies of the nodes.
use super::{HTML, LiveNode, NodeId, Tree};
use crate::{
    Object,
    protocol::service::{Argument, ResultValue},
};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub enum Filter {
    All,
    AllNamed(String),
    WindowNamed(String),
    ChildNodes,
    Children,
    Scripts,
    Forms,
    Images,
    Links,
    FormElements,
    FormNamed(String),
    FieldSetElements,
    SelectOptions,
    SelectedOptions,
    Labels,
    Tag(String),
    Name(String),
    Namespace(String, String),
    Classes(Vec<String>),
    Static,
}

// HTML's "all named elements" accepts any id, but only certain HTML
// elements contribute a name. Enumeration and lookup must agree.
fn all_name(node: &LiveNode) -> Option<&str> {
    if node.namespace != HTML {
        return None;
    }
    match node.name.as_str() {
        "a" | "button" | "embed" | "form" | "frame" | "frameset" | "iframe" | "img" | "input"
        | "map" | "meta" | "object" | "select" | "textarea" => node.attr("name"),
        _ => None,
    }
}

fn all_matches(node: &LiveNode, name: &str) -> bool {
    node.attr("id") == Some(name) || all_name(node) == Some(name)
}

// Unlike document.all, only these four HTML tags contribute a name to Window.
fn window_name(node: &LiveNode) -> Option<&str> {
    match node.name.as_str() {
        "embed" | "form" | "img" | "object" if node.namespace == HTML => node.attr("name"),
        _ => None,
    }
}

// Cache document names, never arbitrary keys looked up by script. A duplicate
// needs a live view, not a snapshot of the nodes at the time of this lookup.
pub(super) struct WindowNames {
    version: (u64, u64),
    entries: HashMap<String, Option<NodeId>>,
}

impl Tree {
    pub fn window_named_item(&mut self, root: NodeId, key: &str) -> Option<ResultValue> {
        if key.is_empty() {
            return None;
        }
        let version = (self.structure, self.attributes);
        let index = self.documents.get(&root)?.window_names.as_ref();
        if index.is_none_or(|cache| cache.version != version) {
            let mut entries = HashMap::new();
            for id in self.subtree(root).skip(1) {
                let node = &self[id];
                if node.kind != 1 {
                    continue;
                }
                let attr = node.attr("id");
                let name = window_name(node).filter(|&s| Some(s) != attr);
                for key in [attr, name].into_iter().flatten().filter(|s| !s.is_empty()) {
                    entries
                        .entry(key.to_owned())
                        .and_modify(|v| *v = None)
                        .or_insert(Some(id));
                }
            }
            self.documents.get_mut(&root)?.window_names = Some(WindowNames { version, entries });
        }
        Some(
            match self.documents[&root]
                .window_names
                .as_ref()?
                .entries
                .get(key)?
            {
                Some(id) => ResultValue::Node(*id),
                None => {
                    ResultValue::Collection(Collection::new(root, Filter::WindowNamed(key.into())))
                }
            },
        )
    }
}

pub struct Collection {
    pub root: NodeId,
    pub filter: Filter,
    members: Vec<NodeId>,
    version: Option<(u64, u64, u64)>,
}
impl Collection {
    pub(super) fn new(root: NodeId, filter: Filter) -> Self {
        Self {
            root,
            filter,
            members: vec![],
            version: None,
        }
    }
    pub fn snapshot(root: NodeId, ids: Vec<NodeId>) -> Self {
        Self {
            members: ids,
            ..Self::new(root, Filter::Static)
        }
    }
    pub fn brand(&self) -> &'static str {
        match self.filter {
            Filter::All => "HTMLAllCollection",
            Filter::ChildNodes | Filter::Name(_) | Filter::Labels | Filter::Static => "NodeList",
            Filter::FormNamed(_) => "RadioNodeList",
            Filter::FormElements => "HTMLFormControlsCollection",
            Filter::SelectOptions => "HTMLOptionsCollection",
            _ => "HTMLCollection",
        }
    }
    pub fn object(&self) -> Object {
        Object::new(self.brand(), None, ())
    }
    pub fn static_members(&self) -> Option<&[NodeId]> {
        (self.filter == Filter::Static).then_some(&self.members)
    }
    pub fn members<'a>(&'a mut self, tree: &'a Tree) -> &'a [NodeId] {
        if self.filter == Filter::Static {
            return &self.members;
        }
        if self.filter == Filter::ChildNodes {
            return &tree[self.root].children;
        }
        let version = (
            tree.structure,
            if matches!(
                self.filter,
                Filter::Classes(_)
                    | Filter::Name(_)
                    | Filter::AllNamed(_)
                    | Filter::WindowNamed(_)
                    | Filter::Links
                    | Filter::FormElements
                    | Filter::FormNamed(_)
                    | Filter::FieldSetElements
                    | Filter::Labels
            ) {
                tree.attributes
            } else {
                0
            },
            if matches!(self.filter, Filter::SelectedOptions | Filter::FormNamed(_)) {
                tree.form_version
            } else {
                0
            },
        );
        if self.version != Some(version) {
            self.members.clear();
            match &self.filter {
                Filter::Children => self.members.extend(
                    tree[self.root]
                        .children
                        .iter()
                        .copied()
                        .filter(|&id| tree[id].kind == 1),
                ),
                Filter::FormElements => self.members.extend(tree.form_controls(self.root)),
                Filter::FormNamed(name) => {
                    self.members.extend(tree.named_controls(self.root, name))
                }
                Filter::FieldSetElements => self.members.extend(tree.fieldset_controls(self.root)),
                Filter::SelectOptions => self.members.extend(tree.select_options(self.root)),
                Filter::SelectedOptions => self.members.extend(
                    tree.select_options(self.root)
                        .into_iter()
                        .filter(|&id| tree.selected(id)),
                ),
                Filter::Labels => {
                    let doc_root = tree.root(self.root);
                    self.members
                        .extend(tree.subtree(doc_root).skip(1).filter(|&id| {
                            tree.is_html_tag(id, "label")
                                && tree.label_control(id) == Some(self.root)
                        }));
                }
                filter => self
                    .members
                    .extend(tree.subtree(self.root).skip(1).filter(|&id| {
                        let node = &tree[id];
                        if node.kind != 1 {
                            return false;
                        }
                        match filter {
                            Filter::All => true,
                            Filter::AllNamed(name) => all_matches(node, name),
                            Filter::WindowNamed(name) => {
                                node.attr("id") == Some(name) || window_name(node) == Some(name)
                            }
                            Filter::Scripts => node.namespace == HTML && node.name == "script",
                            Filter::Forms => node.namespace == HTML && node.name == "form",
                            Filter::Images => node.namespace == HTML && node.name == "img",
                            Filter::Links => {
                                node.namespace == HTML
                                    && matches!(node.name.as_str(), "a" | "area")
                                    && node.attr("href").is_some()
                            }
                            Filter::Name(name) => {
                                node.namespace == HTML && node.attr("name") == Some(name.as_str())
                            }
                            Filter::Tag(tag) => {
                                tag == "*"
                                    || if node.namespace == HTML {
                                        node.name.eq_ignore_ascii_case(tag)
                                    } else {
                                        node.qualified() == *tag
                                    }
                            }
                            Filter::Namespace(ns, name) => {
                                (ns == "*" || *ns == node.namespace)
                                    && (name == "*" || *name == node.name)
                            }
                            Filter::Classes(wanted) => {
                                !wanted.is_empty()
                                    && node.attr("class").is_some_and(|s| {
                                        wanted.iter().all(|c| {
                                            s.split_ascii_whitespace().any(|token| token == c)
                                        })
                                    })
                            }
                            _ => false,
                        }
                    })),
            }
            self.version = Some(version);
        }
        &self.members
    }
    pub fn item(&mut self, tree: &Tree, index: u32) -> Option<NodeId> {
        self.members(tree).get(index as usize).copied()
    }
    pub fn named(&mut self, tree: &Tree, name: &str) -> Option<ResultValue> {
        if name.is_empty()
            || !matches!(
                self.brand(),
                "HTMLCollection"
                    | "HTMLAllCollection"
                    | "HTMLOptionsCollection"
                    | "HTMLFormControlsCollection"
            )
        {
            return None;
        }
        if self.filter == Filter::All {
            let root = self.root;
            let mut matches = self
                .members(tree)
                .iter()
                .copied()
                .filter(|&id| all_matches(&tree[id], name));
            let first = matches.next()?;
            return Some(if matches.next().is_some() {
                ResultValue::Collection(Self::new(root, Filter::AllNamed(name.to_owned())))
            } else {
                ResultValue::Node(first)
            });
        }
        let members = self.members(tree);
        let mut by_name = None;
        for &id in members {
            let n = &tree[id];
            if n.attr("id") == Some(name) {
                return Some(ResultValue::Node(id));
            }
            if by_name.is_none() && n.namespace == HTML && n.attr("name") == Some(name) {
                by_name = Some(id);
            }
        }
        by_name.map(ResultValue::Node)
    }
    pub fn named_value(&mut self, tree: &Tree, name: &str) -> Option<ResultValue> {
        if self.filter == Filter::FormElements {
            return tree.form_named_item(self.root, name);
        }
        self.named(tree, name)
    }
    pub fn names(&mut self, tree: &Tree) -> Vec<String> {
        let mut seen = HashSet::new();
        let mut names = vec![];
        let all = self.filter == Filter::All;
        for &id in self.members(tree) {
            let node = &tree[id];
            for value in [
                node.attr("id"),
                if all {
                    all_name(node)
                } else {
                    node.attr("name").filter(|_| node.namespace == HTML)
                },
            ]
            .into_iter()
            .flatten()
            {
                if !value.is_empty() && seen.insert(value) {
                    names.push(value.to_owned());
                }
            }
        }
        names
    }
    pub fn invoke(
        &mut self,
        tree: &mut Tree,
        key: &str,
        write: bool,
        args: &[Argument],
    ) -> Option<ResultValue> {
        let value = match (key, write, args) {
            ("length", false, []) => {
                return Some(ResultValue::Number(self.members(tree).len() as f64));
            }
            ("length", true, [Argument::Index(count)]) if self.filter == Filter::SelectOptions => {
                tree.set_select_length(self.root, *count);
                return Some(ResultValue::Undefined);
            }
            ("selectedIndex", false, []) if self.filter == Filter::SelectOptions => {
                return Some(ResultValue::Number(
                    tree.select_selected_index(self.root) as f64
                ));
            }
            ("selectedIndex", true, [Argument::Index(index)])
                if self.filter == Filter::SelectOptions =>
            {
                tree.set_select_selected_index(self.root, *index as i32);
                return Some(ResultValue::Undefined);
            }
            ("remove", false, [Argument::Index(index)]) if self.filter == Filter::SelectOptions => {
                tree.select_remove_index(self.root, *index as i32);
                return Some(ResultValue::Undefined);
            }
            ("item", false, [Argument::Index(i)]) => self.item(tree, *i).map(ResultValue::Node),
            ("item", false, [Argument::Missing]) => None,
            ("item" | "namedItem", false, [Argument::Text(s)]) => self.named_value(tree, s),
            ("value", false, []) if matches!(self.filter, Filter::FormNamed(_)) => {
                return Some(ResultValue::Text(
                    tree.radio_node_list_value(self.members(tree)),
                ));
            }
            ("value", true, [Argument::Text(s)]) if matches!(self.filter, Filter::FormNamed(_)) => {
                let ids = self.members(tree).to_vec();
                tree.set_radio_node_list_value(&ids, s);
                return Some(ResultValue::Undefined);
            }
            _ => return None,
        };
        Some(value.unwrap_or(ResultValue::Null))
    }
}
