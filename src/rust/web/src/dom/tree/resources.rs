//! DOM-side insertion facts and reflected properties. The loader owns
//! preparation, resource policy, scheduling and browsing contexts.
use super::{HTML, NodeId, Tree};
use crate::{
    Action,
    protocol::service::{Argument, Param, ResultValue},
};
use url::Url;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResourceChange {
    Script(NodeId),
    Link(NodeId),
    DetachLink(NodeId),
    Frame(NodeId),
    DetachFrame(NodeId),
}

pub(super) fn signature(owner: &str, key: &str, action: Action) -> Option<&'static [Param]> {
    let input = match (owner, key) {
        ("HTMLAnchorElement", "origin") if action == Action::Get => return Some(&[]),
        ("HTMLAnchorElement", "toString") if action == Action::Method => return Some(&[]),
        (
            "HTMLAnchorElement",
            "href" | "protocol" | "username" | "password" | "host" | "hostname" | "port"
            | "pathname" | "search" | "hash",
        ) => &[Param::UsvString],
        ("HTMLMetaElement", "content") => &[Param::String],
        (
            "HTMLIFrameElement" | "HTMLImageElement" | "HTMLEmbedElement" | "HTMLObjectElement",
            "name",
        ) => &[Param::String],
        ("HTMLScriptElement", "src") => &[Param::ScriptUrl],
        ("HTMLScriptElement", "text") => &[Param::ScriptText],
        ("HTMLScriptElement", "textContent" | "crossOrigin" | "referrerPolicy")
        | ("HTMLLinkElement", "crossOrigin") => &[Param::NullableString],
        ("HTMLScriptElement", "innerText") => &[Param::ScriptNullToEmpty],
        (
            "HTMLScriptElement",
            "type" | "integrity" | "fetchPriority" | "charset" | "event" | "htmlFor",
        ) => &[Param::String],
        ("HTMLScriptElement", "async" | "defer" | "noModule") => &[Param::Boolean],
        ("HTMLIFrameElement", "srcdoc") => &[Param::HtmlText],
        ("HTMLIFrameElement", "src") | ("HTMLBaseElement" | "HTMLLinkElement", "href") => {
            &[Param::UsvString]
        }
        ("HTMLLinkElement", "rel") | ("HTMLLinkElement" | "HTMLStyleElement", "media" | "type") => {
            &[Param::String]
        }
        _ => return None,
    };
    match action {
        Action::Get => Some(&[]),
        Action::Set => Some(input),
        _ => None,
    }
}

impl Tree {
    pub(super) fn invalidate_base_uri(&mut self, document: NodeId) {
        if let Some(state) = self.documents.get_mut(&document) {
            state.base_version = state.base_version.wrapping_add(1);
            state.base_uri.get_mut().take();
        }
    }

    pub fn connected(&self, id: NodeId) -> bool {
        self.contains_id(id) && self[self.shadow_including_root(id)].kind == 9
    }

    pub fn set_current_script(&mut self, document: NodeId, script: Option<NodeId>) {
        if let Some(state) = self.documents.get_mut(&document) {
            state.current_script = script;
        }
    }

    pub fn set_fallback_base(&mut self, document: NodeId, base: String) {
        if let Some(state) = self.documents.get_mut(&document) {
            state.fallback_base = Some(base);
        }
        self.invalidate_base_uri(document);
    }

    fn fallback_base(&self, document: NodeId) -> &str {
        let state = &self.documents[&document];
        state.fallback_base.as_deref().unwrap_or(&state.url)
    }

    pub fn base_uri(&self, id: NodeId) -> String {
        let document = self.document(id);
        let state = &self.documents[&document];
        if let Some((version, value)) = state.base_uri.borrow().as_ref()
            && *version == state.base_version
        {
            return value.clone();
        }
        let version = state.base_version;
        let fallback = self.fallback_base(document);
        let value = self
            .subtree(document)
            .map(|n| &self[n])
            .filter(|n| n.name == "base" && n.namespace == HTML)
            .find_map(|n| n.attr("href"))
            .and_then(|href| Url::parse(fallback).ok()?.join(href).ok())
            .filter(|url| !matches!(url.scheme(), "javascript" | "data"))
            .map_or_else(|| fallback.to_owned(), String::from);
        *state.base_uri.borrow_mut() = Some((version, value.clone()));
        value
    }

    /// Only immediate text children supply classic inline source.
    pub fn script_text(&self, id: NodeId) -> String {
        self[id]
            .children
            .iter()
            .copied()
            .filter(|&n| self[n].kind == 3)
            .map(|n| self[n].text.as_str())
            .collect()
    }

    pub fn script_async(&self, id: NodeId) -> bool {
        self[id].force_async || self[id].attr("async").is_some()
    }

    pub fn script_started(&self, id: NodeId) -> bool {
        self[id].started
    }

    pub fn mark_script_started(&mut self, id: NodeId) {
        self[id].started = true;
    }

    pub(super) fn anchor_property(
        &mut self,
        id: NodeId,
        key: &str,
        write: bool,
        args: &[Argument],
    ) -> Option<ResultValue> {
        use crate::primitives::values::Address;
        use ResultValue::{Text, Undefined};

        if write && key == "href" {
            self.set_attr(id, "href", Some(args.first()?.text()?));
            return Some(Undefined);
        }

        // Resolve the current content attribute against its owning document.
        // A missing href has no URL, whereas href="" resolves to the base.
        let raw = self[id].attr("href");
        let Some(mut address) = raw.and_then(|s| Address::anchor(s, &self.base_uri(id))) else {
            return Some(if write {
                Undefined
            } else {
                Text(
                    match key {
                        "href" | "toString" => raw.unwrap_or_default(),
                        "protocol" => ":",
                        _ => "",
                    }
                    .into(),
                )
            });
        };
        if !write {
            return Some(Text(address.component(key)?.into_owned()));
        }
        if let Some(href) = address.write_anchor(key, args.first()?.text()?) {
            self.set_attr(id, "href", Some(&href));
        }
        Some(Undefined)
    }

    pub(super) fn resource_property(
        &mut self,
        id: NodeId,
        key: &str,
        write: bool,
        args: &[Argument],
    ) -> Option<ResultValue> {
        use ResultValue::{Bool, Null, Text, Undefined};
        let attribute = match key {
            "noModule" => "nomodule",
            "crossOrigin" => "crossorigin",
            "referrerPolicy" => "referrerpolicy",
            "fetchPriority" => "fetchpriority",
            "htmlFor" => "for",
            _ => key,
        };
        if write {
            match (key, args.first()?) {
                ("text" | "textContent" | "innerText", Argument::Text(text)) => {
                    self.replace_text(id, text)
                }
                ("textContent", Argument::Null) => self.replace_text(id, ""),
                ("crossOrigin" | "referrerPolicy", Argument::Null) => {
                    self.set_attr(id, attribute, None)
                }
                (_, Argument::Text(text)) => self.set_attr(id, attribute, Some(text)),
                (_, Argument::Bool(enabled)) => {
                    if key == "async" && !enabled {
                        // Setting false matters even when no attribute exists.
                        self[id].force_async = false;
                    }
                    self.set_attr(id, attribute, enabled.then_some(""));
                }
                _ => return None,
            }
            return Some(Undefined);
        }
        let value = self[id].attr(attribute);
        Some(match key {
            "text" => Text(self.script_text(id)),
            "textContent" | "innerText" => Text(self.text_content(id)),
            "async" => Bool(self.script_async(id)),
            "defer" | "noModule" => Bool(value.is_some()),
            "crossOrigin" => match value {
                None => Null,
                Some(raw) if raw.eq_ignore_ascii_case("use-credentials") => {
                    Text("use-credentials".into())
                }
                Some(_) => Text("anonymous".into()),
            },
            "referrerPolicy" => {
                let policy = value
                    .map(str::to_ascii_lowercase)
                    .filter(|s| {
                        matches!(
                            s.as_str(),
                            "" | "no-referrer"
                                | "no-referrer-when-downgrade"
                                | "origin"
                                | "origin-when-cross-origin"
                                | "same-origin"
                                | "strict-origin"
                                | "strict-origin-when-cross-origin"
                                | "unsafe-url"
                        )
                    })
                    .unwrap_or_default();
                Text(policy)
            }
            "fetchPriority" => {
                let prio = match value.map(str::to_ascii_lowercase).as_deref() {
                    Some("high") => "high",
                    Some("low") => "low",
                    _ => "auto",
                };
                Text(prio.into())
            }
            "href" if value.is_none() && self[id].name == "base" => {
                Text(self.documents[&self.document(id)].url.clone())
            }
            "src" | "href" => {
                let base = if self[id].name == "base" {
                    self.fallback_base(self.document(id)).to_owned()
                } else {
                    self.base_uri(id)
                };
                Text(value.map_or_else(String::new, |raw| {
                    let raw = raw.trim_ascii();
                    Url::parse(&base)
                        .and_then(|url| url.join(raw))
                        .map_or_else(|_| raw.to_owned(), String::from)
                }))
            }
            _ => Text(value.unwrap_or_default().into()),
        })
    }

    pub fn take_resource_changes(&mut self) -> Vec<ResourceChange> {
        std::mem::take(&mut self.resources)
    }

    pub(super) fn resource_attr_changed(&mut self, id: NodeId, name: &str) {
        let (is_html, is_base, document) = {
            let node = &self[id];
            (node.namespace == HTML, node.name == "base", node.document)
        };
        if is_html && is_base && name == "href" {
            self.invalidate_base_uri(document);
        }
        if !is_html {
            return;
        }
        let node = &self[id];
        let change = match (node.name.as_str(), name) {
            ("script", "async") => {
                if self[id].attr("async").is_some() {
                    self[id].force_async = false;
                }
                return;
            }
            ("script", "src") if !node.started && node.attr("src").is_some() => {
                ResourceChange::Script(id)
            }
            ("iframe", "srcdoc") => ResourceChange::Frame(id),
            ("iframe", "src") if node.attr("srcdoc").is_none() => ResourceChange::Frame(id),
            ("link", "href" | "rel" | "type" | "disabled") => ResourceChange::Link(id),
            _ => return,
        };
        if self.connected(id) {
            self.resources.push(change);
        }
    }

    /// A removal and insertion in the same mutation still retire the old
    /// browsing context. Preserve both facts even for a moved subtree.
    pub(super) fn resource_children_changed(
        &mut self,
        parent: NodeId,
        removed: &[NodeId],
        added: &[NodeId],
    ) {
        let mut changes = vec![];
        for (inserting, roots) in [(false, removed), (true, added)] {
            for &root in roots {
                let node = &self[root];
                if node.children.is_empty()
                    && !matches!(node.name.as_str(), "iframe" | "script" | "link")
                {
                    continue;
                }
                for id in self.subtree(root) {
                    let n = &self[id];
                    if n.namespace != HTML {
                        continue;
                    }
                    match n.name.as_str() {
                        "link" if inserting => changes.push(ResourceChange::Link(id)),
                        "link" => changes.push(ResourceChange::DetachLink(id)),
                        "iframe" if inserting => changes.push(ResourceChange::Frame(id)),
                        "iframe" => changes.push(ResourceChange::DetachFrame(id)),
                        "script" if inserting && !n.started => {
                            changes.push(ResourceChange::Script(id))
                        }
                        _ => (),
                    }
                }
            }
        }
        let node = &self[parent];
        if !added.is_empty() && node.name == "script" && node.namespace == HTML && !node.started {
            changes.push(ResourceChange::Script(parent));
        }
        if !changes.is_empty() && self.connected(parent) {
            self.resources.extend(changes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::tree::arena::{Document, LiveNode};

    #[test]
    fn base_uri_cache_tracks_href_and_tree_changes() {
        let mut tree = Tree::default();
        let document = tree.new_document(Document {
            url: "https://example.test/dir/page".into(),
            ..Default::default()
        });
        let root = tree.allocate(LiveNode::new(document, 1, "html", ""));
        tree[document].children.push(root);
        tree[root].parent = Some(document);
        assert_eq!(tree.base_uri(root), "https://example.test/dir/page");

        let base = tree.allocate(LiveNode::new(document, 1, "base", ""));
        tree.set_attr(base, "href", Some("/assets/"));
        tree[root].children.push(base);
        tree[base].parent = Some(root);
        tree.changed(root, &[], &[base], None, None);
        assert_eq!(tree.base_uri(root), "https://example.test/assets/");

        tree.set_attr(base, "href", Some("/other/"));
        assert_eq!(tree.base_uri(root), "https://example.test/other/");

        tree[root].children.clear();
        tree[base].parent = None;
        tree.changed(root, &[base], &[], None, None);
        assert_eq!(tree.base_uri(root), "https://example.test/dir/page");
    }

    #[test]
    fn script_attributes_and_async_flag() {
        let mut tree = Tree::default();
        let document = tree.new_document(Document {
            url: "https://example.test/".into(),
            ..Default::default()
        });
        let script = tree.allocate(LiveNode::new(document, 1, "script", ""));
        assert!(tree.script_async(script));
        tree.set_attr(script, "async", Some(""));
        assert!(tree.script_async(script));
        tree.set_attr(script, "async", None);
        assert!(!tree.script_async(script));

        assert!(matches!(
            tree.resource_property(script, "crossOrigin", false, &[]),
            Some(ResultValue::Null)
        ));
        tree.resource_property(script, "crossOrigin", true, &[Argument::Text("".into())]);
        assert!(matches!(
            tree.resource_property(script, "crossOrigin", false, &[]),
            Some(ResultValue::Text(ref s)) if s == "anonymous"
        ));
        tree.resource_property(
            script,
            "crossOrigin",
            true,
            &[Argument::Text("use-credentials".into())],
        );
        assert!(matches!(
            tree.resource_property(script, "crossOrigin", false, &[]),
            Some(ResultValue::Text(ref s)) if s == "use-credentials"
        ));
        tree.resource_property(script, "crossOrigin", true, &[Argument::Null]);
        assert!(matches!(
            tree.resource_property(script, "crossOrigin", false, &[]),
            Some(ResultValue::Null)
        ));

        tree.resource_property(
            script,
            "referrerPolicy",
            true,
            &[Argument::Text("INVALID".into())],
        );
        assert!(matches!(
            tree.resource_property(script, "referrerPolicy", false, &[]),
            Some(ResultValue::Text(ref s)) if s.is_empty()
        ));
        tree.resource_property(
            script,
            "referrerPolicy",
            true,
            &[Argument::Text("NO-REFERRER".into())],
        );
        assert!(matches!(
            tree.resource_property(script, "referrerPolicy", false, &[]),
            Some(ResultValue::Text(ref s)) if s == "no-referrer"
        ));
        tree.resource_property(
            script,
            "fetchPriority",
            true,
            &[Argument::Text("HIGH".into())],
        );
        assert!(matches!(
            tree.resource_property(script, "fetchPriority", false, &[]),
            Some(ResultValue::Text(ref s)) if s == "high"
        ));
        tree.resource_property(
            script,
            "fetchPriority",
            true,
            &[Argument::Text("bogus".into())],
        );
        assert!(matches!(
            tree.resource_property(script, "fetchPriority", false, &[]),
            Some(ResultValue::Text(ref s)) if s == "auto"
        ));
        tree.resource_property(
            script,
            "textContent",
            true,
            &[Argument::Text("window.x=1".into())],
        );
        assert_eq!(tree.script_text(script), "window.x=1");
        tree.resource_property(
            script,
            "innerText",
            true,
            &[Argument::Text("window.y=2".into())],
        );
        assert_eq!(tree.script_text(script), "window.y=2");
    }
}
