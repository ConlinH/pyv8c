//! Live views are invalidated by structure and (for class/name queries) attribute
//! changes. A static result owns only stable IDs, never copies of the nodes.
use super::{HTML, LiveNode, NodeId, Tree};
use crate::{
    Object,
    service::{Argument, ResultValue},
};
use std::collections::HashSet;

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub enum Filter {
    All,
    AllNamed(String),
    ChildNodes,
    Children,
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

pub struct Collection {
    pub root: NodeId,
    pub filter: Filter,
    members: Vec<NodeId>,
    version: Option<(u64, u64)>,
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
            Filter::ChildNodes | Filter::Name(_) | Filter::Static => "NodeList",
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
                Filter::Classes(_) | Filter::Name(_) | Filter::AllNamed(_)
            ) {
                tree.attributes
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
        if name.is_empty() || self.brand() == "NodeList" {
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
    pub fn invoke(&mut self, tree: &Tree, key: &str, args: &[Argument]) -> Option<ResultValue> {
        let value = match (key, args) {
            ("length", []) => return Some(ResultValue::Number(self.members(tree).len() as f64)),
            ("item", [Argument::Index(i)]) => self.item(tree, *i).map(ResultValue::Node),
            ("item", [Argument::Missing]) => None,
            ("item" | "namedItem", [Argument::Text(s)]) => self.named(tree, s),
            _ => return None,
        };
        Some(value.unwrap_or(ResultValue::Null))
    }
}
