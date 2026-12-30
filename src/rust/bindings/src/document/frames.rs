//! Frame identity survives document replacement, but not DOM removal.
use super::*;
use crate::diagnostics::{Reporter, runtime_log};
use crate::linker::access::PropertyView;
use pyv8c_web::primitives::exception::DomException;

pub(crate) struct Child {
    pub parent: Realm,
    pub active: Realm,
    pub ticket: Option<Ticket>,
    pub waiting: bool,
}
pub(super) struct Mount {
    pub parent: Realm,
    pub node: NodeId,
    pub snapshot: Snapshot,
    pub history_mode: pyv8c_web::dom::document::HistoryMode,
}
impl Loading {
    pub(crate) fn child(&self, node: NodeId) -> Option<&Child> {
        self.frames.get(&node)
    }
    pub(crate) fn parent(&self, realm: Realm) -> Option<(Realm, NodeId)> {
        self.documents.get(&realm)?.parent
    }

    pub(super) fn detach(&mut self, node: NodeId) -> Option<Realm> {
        let child = self.frames.remove(&node)?;
        if let Some(ticket) = child.ticket {
            self.cancel(ticket);
        }
        Some(child.active)
    }
    fn global(&self, realm: Realm, key: &str) -> Realm {
        match key {
            "parent" | "top" if !self.documents.contains_key(&realm) => 0,
            "parent" => self
                .documents
                .get(&realm)
                .and_then(|d| d.parent)
                .map_or(realm, |p| p.0),
            "top" => self.root(realm),
            _ => realm,
        }
    }
    pub(crate) fn same_origin(&self, a: Realm, b: Realm) -> bool {
        self.documents
            .get(&a)
            .zip(self.documents.get(&b))
            .is_some_and(|(x, y)| x.token == y.token)
    }
    pub(crate) fn length(&self, realm: Realm) -> u32 {
        self.frames.values().filter(|c| c.parent == realm).count() as u32
    }
}
impl DomState {
    pub(crate) fn named_child(&self, realm: Realm, name: &str) -> Option<Realm> {
        let load = &self.loading;
        if name.is_empty()
            || !load
                .frames
                .values()
                .any(|child| child.parent == realm && load.window_name(child.active) == name)
        {
            return None;
        }
        // Scoped child lookup uses document order, excluding shadow trees.
        let root = load.document_node(realm)?;
        let (node, child) = self.tree.subtree(root).find_map(|node| {
            let child = load.child(node)?;
            (child.parent == realm && load.window_name(child.active) == name)
                .then_some((node, child.active))
        })?;
        (load.same_origin(realm, child) || self.tree[node].attr("name") == Some(name))
            .then_some(child)
    }

    pub(crate) fn location_url(&self, realm: Realm) -> Option<&str> {
        self.tree
            .document_url(self.loading.documents.get(&realm)?.node)
    }
}
impl Session {
    // Both Window and Document expose the same live wrapper. A replacement
    // document gets a new identity even when its WindowProxy is reused.
    pub(crate) fn location(&mut self, realm: Realm) -> Option<Output> {
        let Some(doc) = self.dom.loading.documents.get(&realm) else {
            return self.output(Value::Null);
        };
        let brand = self.class_id("Location")?;
        let handle = if let Some(id) = doc.location.filter(|id| self.objects.contains_key(id)) {
            id
        } else {
            let anchor = *self.dom.graph.pins.get(&doc.node)?;
            let id = self.insert(pyv8c_web::object::Object::location(realm, doc.node));
            self.dom.loading.documents.get_mut(&realm)?.location = Some(id);
            self.dom
                .graph
                .retain(id, anchor, crate::runtime::graph::Edge::SameObject);
            id
        };
        Some(Output {
            kind: Kind::Object,
            brand,
            handle,
            ..Default::default()
        })
    }
    pub(crate) fn navigate_location(
        &mut self,
        caller: Realm,
        target: Realm,
        target_doc_node: NodeId,
        input: &str,
        mode: pyv8c_web::dom::document::HistoryMode,
    ) -> Option<Output> {
        use pyv8c_web::dom::document::HistoryMode;
        use pyv8c_web::runtime::history::SessionHistory;
        let load = &self.dom.loading;
        let (Some(from), Some(to)) = (load.documents.get(&caller), load.documents.get(&target))
        else {
            return Some(Output::default());
        };
        if to.node != target_doc_node {
            return Some(Output::default());
        }
        // A cross-origin child cannot redirect its ancestors. Only navigate
        // same-origin windows or live descendants, never a stale Location.
        if !load.same_origin(caller, target) {
            let mut ancestor = target;
            while ancestor != caller {
                let Some((parent, _)) = load.documents.get(&ancestor).and_then(|d| d.parent) else {
                    return self.output(denied());
                };
                ancestor = parent;
            }
        }
        let parent_frame = to.parent;
        if let Some((_, node)) = parent_frame
            && !load.frames.get(&node).is_some_and(|f| f.active == target)
        {
            return Some(Output::default());
        }
        let Ok(url) = resolve(input, Some(&self.dom.tree.base_uri(from.node))) else {
            return self.output(Value::Throw(DomException::new(
                "Invalid navigation URL".into(),
                "SyntaxError".into(),
            )));
        };
        let old_url = self.dom.tree.document_url(to.node).unwrap_or("").to_owned();
        let resolved_str: String = url.clone().into();
        if SessionHistory::same_document_fragment(&old_url, &resolved_str) {
            let hash_changed =
                SessionHistory::fragment_of(&old_url) != SessionHistory::fragment_of(&resolved_str);
            let replace =
                mode == HistoryMode::Replace || !load.completely_loaded(target) || !hash_changed;
            self.commit_fragment_navigation(
                target,
                target_doc_node,
                old_url,
                resolved_str,
                replace,
                hash_changed,
            );
            return Some(Output::default());
        }
        if !matches!(url.scheme(), "http" | "https") && resolved_str != "about:blank" {
            return self.output(denied());
        }
        let effective_mode = if mode == HistoryMode::Push && !load.completely_loaded(target) {
            HistoryMode::Replace
        } else {
            mode
        };
        let from_url = self
            .dom
            .tree
            .document_url(from.node)
            .unwrap_or("")
            .to_owned();
        let referrer = if from.origin == "null" {
            String::new()
        } else {
            SessionHistory::effective_referrer(&from_url, &resolved_str)
        };
        if let Some((parent, node)) = parent_frame {
            self.request_frame(
                parent,
                node,
                resolved_str,
                None,
                referrer,
                false,
                effective_mode,
            );
        } else {
            self.request_top_navigation(resolved_str, referrer, effective_mode, 0);
        }
        Some(Output::default())
    }
    pub(crate) fn navigate_hash(
        &mut self,
        realm: Realm,
        doc_node: NodeId,
        value: &str,
    ) -> Option<Output> {
        use pyv8c_web::runtime::history::SessionHistory;
        if self.dom.loading.document_node(realm) != Some(doc_node) {
            return self.output(Value::Undefined);
        }
        let Some(old_url) = self.dom.location_url(realm).map(str::to_owned) else {
            return self.output(Value::Undefined);
        };
        let Some((new_url, changed)) = SessionHistory::set_location_hash(&old_url, value) else {
            return self.output(Value::Undefined);
        };
        if !changed {
            return self.output(Value::Undefined);
        }
        let replace = !self.dom.loading.completely_loaded(realm);
        self.commit_fragment_navigation(realm, doc_node, old_url, new_url, replace, true);
        self.output(Value::Undefined)
    }
    pub(crate) fn reload_location(&mut self, realm: Realm, doc_node: NodeId) -> Option<Output> {
        use pyv8c_web::dom::document::HistoryMode;
        use pyv8c_web::runtime::history::SessionHistory;
        let load = &self.dom.loading;
        if load.document_node(realm) != Some(doc_node) {
            return self.output(Value::Undefined);
        }
        let url = self
            .dom
            .tree
            .document_url(doc_node)
            .unwrap_or("")
            .to_owned();
        let origin = load.serialized_origin(realm).unwrap_or("null");
        let referrer = if origin == "null" {
            String::new()
        } else {
            SessionHistory::effective_referrer(&url, &url)
        };
        if let Some((parent, node)) = load.parent(realm) {
            self.request_frame(
                parent,
                node,
                url,
                None,
                referrer,
                false,
                HistoryMode::Reload,
            );
        } else {
            self.request_top_navigation(url, referrer, HistoryMode::Reload, 0);
        }
        self.output(Value::Undefined)
    }
    fn commit_fragment_navigation(
        &mut self,
        realm: Realm,
        doc_node: NodeId,
        old_url: String,
        new_url: String,
        replace: bool,
        hash_changed: bool,
    ) {
        use crate::api::window::history::HistoryTask;
        use pyv8c_web::runtime::history::EntryTarget;
        let Some((doc_id, entry_id)) = self.dom.loading.document_history(realm) else {
            return;
        };
        let parent = self.dom.loading.parent(realm);
        let is_top = parent.is_none();
        let target = match parent {
            None => EntryTarget::Top,
            Some((_, node)) => EntryTarget::Frame(node.key()),
        };
        let _ = self.dom.tree.set_document_url(doc_node, new_url.clone());
        let new_entry_id = if replace && self.history.inner.entry(entry_id).is_none() {
            let scroll = self
                .history
                .frame_local
                .get(&doc_id)
                .map_or("auto", |e| e.2);
            self.history.frame_local.insert(doc_id, (None, 0, scroll));
            entry_id
        } else {
            self.history.inner.fragment_navigate(
                target,
                doc_id,
                entry_id,
                new_url.clone(),
                !replace,
            )
        };
        self.dom.loading.set_history_entry_id(realm, new_entry_id);
        if is_top {
            let ticket = self.allocate_id();
            self.dom
                .loading
                .outgoing
                .push(crate::bridge::resources::Command::url_sync(
                    ticket,
                    new_url.clone(),
                ));
        }
        self.queue_popstate_sync(realm, doc_node);
        if hash_changed {
            self.history.tasks.push_back(HistoryTask::HashChange {
                realm,
                old_url,
                new_url,
            });
        }
    }
    pub(crate) fn request_top_navigation(
        &mut self,
        url: String,
        referrer: String,
        mode: pyv8c_web::dom::document::HistoryMode,
        target_entry_id: u64,
    ) {
        use pyv8c_web::dom::document::HistoryMode;
        if let Some(old) = self.history.pending_top_nav.take() {
            if let Some(pos) = self
                .dom
                .loading
                .outgoing
                .iter()
                .position(|c| c.ticket == old && c.kind == crate::resource_abi::NAVIGATE)
            {
                self.dom.loading.outgoing.remove(pos);
            } else {
                self.dom
                    .loading
                    .outgoing
                    .push(crate::bridge::resources::Command::cancel(old));
            }
        }
        let ticket = self.allocate_id();
        self.history.pending_top_nav = Some(ticket);
        let flags = match mode {
            HistoryMode::Push => crate::resource_abi::NAV_PUSH,
            HistoryMode::Replace => crate::resource_abi::NAV_REPLACE,
            HistoryMode::Reload => crate::resource_abi::NAV_RELOAD,
            HistoryMode::Traverse => crate::resource_abi::NAV_TRAVERSE,
        };
        self.dom
            .loading
            .outgoing
            .push(crate::bridge::resources::Command::navigate(
                ticket,
                flags,
                url,
                referrer,
                target_entry_id,
            ));
    }
    pub(super) fn prepare_frame(&mut self, realm: Realm, node: NodeId, run: &mut Run) {
        let reporter = Reporter::for_session(self);
        let tree = &self.dom.tree;
        let load = &self.dom.loading;
        let Some(doc) = load.documents.get(&realm) else {
            return;
        };
        if !tree.connected(node) || tree.document(node) != doc.node {
            return;
        }
        if !load.frames.contains_key(&node) {
            // Avoid unbounded nesting, including recursive network documents.
            let mut cursor = realm;
            for depth in 0..=32 {
                if depth == 32 || load.frames.len() >= 1000 {
                    runtime_log!(reporter, 1, "iframe.creation.rejected", {"realm":realm,"reason":"frame_limit","depth":depth});
                    return;
                }
                let Some((parent, _)) = load.documents.get(&cursor).and_then(|d| d.parent) else {
                    break;
                };
                cursor = parent;
            }
            runtime_log!(reporter, 1, "iframe.create.requested", {"parent_realm":realm,"node":format!("{node:?}")});
            run.push(Operation::Navigate(realm, node, true));
            run.push(Operation::Create(
                Mount {
                    parent: realm,
                    node,
                    snapshot: Snapshot::blank(),
                    history_mode: pyv8c_web::dom::document::HistoryMode::Replace,
                },
                0,
            ));
        } else {
            run.push(Operation::Navigate(realm, node, false));
        }
    }
    pub(super) fn navigate_frame(
        &mut self,
        realm: Realm,
        node: NodeId,
        initial: bool,
        run: &mut Run,
    ) {
        let tree = &self.dom.tree;
        let Some(doc) = self.dom.loading.documents.get(&realm) else {
            return;
        };
        let srcdoc = tree[node].attr("srcdoc");
        let src = tree[node].attr("src").unwrap_or("").trim();
        let url = if srcdoc.is_some() {
            "about:srcdoc".to_string()
        } else if src.is_empty() {
            "about:blank".into()
        } else {
            resolve(src, Some(&tree.base_uri(node)))
                .map_or_else(|_| "about:blank".into(), String::from)
        };
        if initial && url == "about:blank" {
            run.push(Operation::Dispatch(realm, node, c"load"));
            return;
        }
        let mode = if initial {
            pyv8c_web::dom::document::HistoryMode::Replace
        } else {
            pyv8c_web::dom::document::HistoryMode::Push
        };
        self.request_frame(
            realm,
            node,
            url,
            srcdoc.map(str::to_owned),
            doc.referrer.clone(),
            initial,
            mode,
        );
    }
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn request_frame(
        &mut self,
        realm: Realm,
        node: NodeId,
        url: String,
        srcdoc: Option<String>,
        referrer: String,
        initial: bool,
        history_mode: pyv8c_web::dom::document::HistoryMode,
    ) {
        let reporter = Reporter::for_session(self);
        let id = self.allocate_id();
        let load = &mut self.dom.loading;
        let Some(frame) = load.frames.get_mut(&node).filter(|f| f.parent == realm) else {
            return;
        };
        if let Some(old) = frame.ticket.take() {
            load.cancel(old);
        }
        runtime_log!(reporter, 1, "iframe.navigation.started", {"parent_realm":realm,"node":format!("{node:?}"),"ticket":id,"source":if srcdoc.is_some(){"srcdoc"}else{"src"},"url":pyv8c_web::network::http::diagnostic_url(&url),"initial":initial});
        let frame = load.frames.get_mut(&node).unwrap();
        frame.waiting = true;
        frame.ticket = Some(id);
        let mut command = crate::bridge::resources::Command::document(
            id,
            if srcdoc.is_some() {
                crate::resource_abi::SRCDOC
            } else {
                crate::resource_abi::FRAME
            },
            url,
            referrer,
        );
        command.source = srcdoc.unwrap_or_default();
        load.requests
            .insert(id, (realm, Destination::Frame(node, history_mode)));
        load.outgoing.push(command);
    }
}
#[unsafe(no_mangle)]
extern "C" fn bindings_retire_child(s: &Session, root: Realm) -> Realm {
    s.dom
        .loading
        .frames
        .values()
        .find(|f| f.parent == root)
        .map_or(0, |f| f.active)
}
#[unsafe(no_mangle)]
extern "C" fn bindings_origin_token(s: &Session, realm: Realm) -> Realm {
    s.dom
        .loading
        .documents
        .get(&realm)
        .map_or(realm, |d| d.token)
}
#[unsafe(no_mangle)]
extern "C" fn bindings_global_realm(s: &Session, realm: Realm, slot: u32) -> Realm {
    s.plan
        .slots
        .get(slot as usize)
        .map_or(0, |v| s.dom.loading.global(realm, s.plan.name(v.member)))
}
#[unsafe(no_mangle)]
extern "C" fn bindings_child(s: &Session, realm: Realm, index: u32) -> Realm {
    let load = &s.dom.loading;
    if index == u32::MAX {
        return load.length(realm);
    }
    let Some(doc) = load.documents.get(&realm) else {
        return 0;
    };
    s.dom
        .tree
        .subtree(doc.node)
        .filter_map(|n| load.frames.get(&n))
        .nth(index as usize)
        .map_or(0, |c| c.active)
}
#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_remote(
    s: &Session,
    realm: Realm,
    brand: u32,
    operation: u32,
    symbol: u32,
    name: *const u16,
    len: usize,
    out: *mut PropertyView,
) -> bool {
    // Operation order follows TraceProperty::Kind.
    const HAS: u32 = 0;
    const DESCRIBE: u32 = 1;
    const GET: u32 = 2;
    const SET: u32 = 3;
    crate::reply(out, || {
        let rows = s.plan.remote.get(&brand)?;
        if operation > SET {
            return None;
        }
        let key = if symbol != 0 {
            ""
        } else {
            if name.is_null() || len > i32::MAX as usize {
                return None;
            }
            let units = unsafe { std::slice::from_raw_parts(name, len) };
            &String::from_utf16(units).ok()?
        };
        if let Some(row) = rows
            .iter()
            .find(|r| r.symbol == symbol && (symbol != 0 || s.name(r.name) == key))
        {
            // Fallback strings are readable but not queryable in Blink.
            return match operation {
                SET if row.setter == u32::MAX => None,
                GET if row.getter == u32::MAX && row.setter != u32::MAX => None,
                HAS if symbol == 0 && key == "then" => None,
                _ => Some(*row),
            };
        }
        if symbol != 0 || brand != s.plan.global || operation == SET || key.is_empty() {
            return None;
        }
        if let Ok(index) = key.parse::<u32>()
            && index != u32::MAX
            && index.to_string() == key
        {
            let target = bindings_child(s, realm, index);
            return (target != 0).then(|| PropertyView::child(target, true));
        }
        if !matches!(operation, GET | DESCRIBE) {
            return None;
        }
        s.dom
            .named_child(realm, key)
            .map(|child| PropertyView::child(child, false))
    })
}

fn denied() -> Value {
    Value::Throw(DomException::new(
        "Blocked a frame with a different origin".into(),
        "SecurityError".into(),
    ))
}

#[unsafe(no_mangle)]
extern "C" fn bindings_access_error(s: &mut Session, out: *mut Output) -> bool {
    crate::reply(out, || s.output(denied()))
}
