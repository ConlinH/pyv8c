//! Engine-independent document storage. Node numbers are local to one snapshot.
use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Node {
    pub kind: u16,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub namespace: String,
    pub parent: Option<u32>,
    pub children: Vec<u32>,
    pub attrs: Vec<(String, String)>,
    pub text: String,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HistoryMode {
    #[default]
    Push,
    Replace,
    Reload,
    Traverse,
}

fn is_zero(v: &u64) -> bool {
    *v == 0
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Snapshot {
    /// Only the initial empty document is installed without a navigation.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub initial: bool,
    pub nodes: Vec<Node>,
    pub html: u32,
    pub head: u32,
    pub body: u32,
    pub url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub referrer: String,
    #[serde(default)]
    pub history_mode: HistoryMode,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub history_target_id: u64,
}

impl Node {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

impl Snapshot {
    pub fn blank() -> Self {
        let element = |name: &str, parent| Node {
            kind: 1,
            name: name.into(),
            parent: Some(parent),
            ..Node::default()
        };
        Self {
            initial: true,
            nodes: vec![
                Node {
                    kind: 9,
                    name: "#document".into(),
                    children: vec![1],
                    ..Node::default()
                },
                Node {
                    children: vec![2, 3],
                    ..element("html", 0)
                },
                element("head", 1),
                element("body", 1),
            ],
            html: 1,
            head: 2,
            body: 3,
            url: "about:blank".into(),
            referrer: String::new(),
            history_mode: HistoryMode::Push,
            history_target_id: 0,
        }
    }

    /// Reject invalid references before the engine can observe a partial tree.
    /// The wire format is preorder, so checking one forward traversal proves
    /// reachability, unique parentage and absence of loops without a second map.
    pub fn is_valid(&self) -> bool {
        let Some(root) = self.nodes.first() else {
            return false;
        };
        if root.kind != 9 || root.parent.is_some() {
            return false;
        }
        let mut pending = vec![(0u32, None)];
        for (index, node) in self.nodes.iter().enumerate() {
            if pending.pop() != Some((index as u32, node.parent)) {
                return false;
            }
            if node.kind != 1 && index != 0 && !node.children.is_empty() {
                return false;
            }
            pending.extend(
                node.children
                    .iter()
                    .rev()
                    .map(|&child| (child, Some(index as u32))),
            );
        }
        let tag = |index: u32, parent: u32| {
            self.nodes
                .get(index as usize)
                .filter(|n| n.kind == 1 && n.parent == Some(parent))
                .map(|n| n.name.as_str())
        };
        pending.is_empty()
            && tag(self.html, 0) == Some("html")
            && tag(self.head, self.html) == Some("head")
            && matches!(tag(self.body, self.html), Some("body" | "frameset"))
    }

    fn subtree(&self, root: u32) -> impl Iterator<Item = (u32, &Node)> {
        let mut pending = vec![root];
        std::iter::from_fn(move || {
            let id = pending.pop()?;
            let node = self.nodes.get(id as usize)?;
            pending.extend(node.children.iter().rev());
            Some((id, node))
        })
    }

    pub fn get_element_by_id(&self, id: &str) -> Option<u32> {
        if id.is_empty() {
            return None;
        }
        self.subtree(0)
            .find(|(_, n)| n.kind == 1 && n.attr("id") == Some(id))
            .map(|(i, _)| i)
    }

    pub fn title_element(&self) -> Option<u32> {
        self.subtree(0)
            .find(|(_, n)| n.kind == 1 && n.name == "title")
            .map(|(i, _)| i)
    }

    pub fn title(&self) -> String {
        self.title_element()
            .map(|id| {
                self.text_content(id)
                    .split_ascii_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default()
    }

    pub fn text_content(&self, id: u32) -> String {
        self.subtree(id)
            .filter(|(index, node)| *index == id || node.kind == 3)
            .map(|(_, node)| node.text.as_str())
            .collect()
    }
}
