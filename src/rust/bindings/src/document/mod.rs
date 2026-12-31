//! The parser, resource queues and navigation barriers stay in Rust.
//! Each engine action ends the Rust borrow before entering JavaScript.
mod frames;
pub(crate) mod modules;
mod scripts;
mod steps;
mod stylesheets;
use crate::bridge::service::{DomState, Kind, Output, Session, Snapshot, Value};
use frames::{Child, Mount};
use pyv8c_web::{
    dom::tree::{NodeId, Parser, ResourceChange},
    network::{http::resolve, integrity},
};
use scripts::Scripts;
use std::collections::{HashMap, VecDeque};
use steps::{Operation, Run};
use stylesheets::Stylesheets;

type Realm = u32;
type Ticket = u64;
type Source = (String, String);
#[derive(Default)]
pub(crate) struct Loading {
    documents: HashMap<Realm, Document>,
    frames: HashMap<NodeId, Child>,
    mounting: Option<Mount>,
    changes: Vec<ResourceChange>,
    pub(crate) sync_effects: VecDeque<(Realm, u64)>,
    runs: HashMap<u64, Run>,
    pub(crate) outgoing: Vec<crate::bridge::resources::Command>,
    requests: HashMap<Ticket, (Realm, Destination)>,
    pub(crate) last: Realm,
}
enum Destination {
    Script(String),
    Style(NodeId),
    Frame(NodeId, pyv8c_web::dom::document::HistoryMode),
}
enum Phase {
    Parsing(Parser),
    Deferred,
    Children,
    Completing,
    // No parser continuation. The mounted document may still acquire new
    // dynamic scripts and frames after completion or navigation cancellation.
    Idle,
}
struct Document {
    node: NodeId,
    location: Option<u64>,
    parent: Option<(Realm, NodeId)>,
    root: Realm,
    token: Realm,
    origin: String,
    referrer: String,
    document_referrer: String,
    document_id: u64,
    history_entry_id: u64,
    completely_loaded: bool,
    window_name: String,
    allow_scripts: bool,
    phase: Phase,
    scripts: Scripts,
    stylesheets: Stylesheets,
    current: Vec<NodeId>,
    commits: VecDeque<(
        NodeId,
        Ticket,
        Option<Snapshot>,
        pyv8c_web::dom::document::HistoryMode,
    )>,
    notify_dom_content_loaded: bool,
    notify: bool,
}
impl Document {
    fn parsed(&mut self) {
        debug_assert!(matches!(self.phase, Phase::Parsing(_)));
        self.phase = Phase::Deferred;
    }
    fn deferred(&mut self) {
        debug_assert!(matches!(self.phase, Phase::Deferred));
        self.phase = Phase::Children;
    }
    fn dom_content_loaded(&mut self) -> bool {
        if !matches!(self.phase, Phase::Children) {
            return false;
        }
        self.notify_dom_content_loaded = self.parent.is_none();
        true
    }
    fn completing(&mut self) {
        debug_assert!(matches!(self.phase, Phase::Children));
        self.phase = Phase::Completing;
    }
    fn finish(&mut self) -> bool {
        if !matches!(self.phase, Phase::Completing) {
            return false;
        }
        self.phase = Phase::Idle;
        self.completely_loaded = true;
        self.notify = self.parent.is_none();
        true
    }
    fn cancel(&mut self) {
        self.phase = Phase::Idle;
        self.notify_dom_content_loaded = false;
        self.notify = false;
        self.scripts = Scripts::default();
        self.stylesheets = Stylesheets::default();
        self.commits.clear();
    }
    fn advanceable(&self, waiting: bool) -> bool {
        match &self.phase {
            Phase::Parsing(_) => self.scripts.unblocked(!self.stylesheets.blocking()),
            Phase::Deferred => self.scripts.deferred_ready(!self.stylesheets.blocking()),
            Phase::Children => self.scripts.empty() && self.stylesheets.empty() && !waiting,
            Phase::Completing | Phase::Idle => false,
        }
    }
}
impl DomState {
    pub(crate) fn retire(&mut self, realm: Realm) {
        self.loading.retire(realm, &mut self.tree);
    }
    pub(crate) fn collect_resources(&mut self) -> bool {
        self.loading.changes = self.tree.take_resource_changes();
        !self.loading.changes.is_empty() || !self.loading.sync_effects.is_empty()
    }
    pub(crate) fn mount(
        &mut self,
        realm: Realm,
        snapshot: Option<Snapshot>,
        history: &mut crate::api::window::history::State,
    ) -> Option<NodeId> {
        let (snapshot, parent, frame_history_mode) = if let Some(snapshot) = snapshot {
            (snapshot, None, None)
        } else {
            let mount = self.loading.mounting.take()?;
            (
                mount.snapshot,
                Some((mount.parent, mount.node)),
                Some(mount.history_mode),
            )
        };
        let url = snapshot.url.clone();
        let mut origin = resolve(&url, None).ok()?.origin().ascii_serialization();
        let mut referrer = url.clone();
        let doc_referrer = snapshot.referrer.clone();
        let history_mode = snapshot.history_mode;
        let history_target_id = snapshot.history_target_id;
        let mut root = realm;
        let mut allow_scripts = true;
        let mut inherited = None;
        let mut opaque = false;
        if let Some((owner, frame)) = parent {
            let doc = self.loading.documents.get(&owner)?;
            root = doc.root;
            allow_scripts = doc.allow_scripts;
            if let Some(sandbox) = self.tree[frame].attr("sandbox") {
                let allows = |s: &str| {
                    sandbox
                        .split_ascii_whitespace()
                        .any(|v| v.eq_ignore_ascii_case(s))
                };
                allow_scripts &= allows("allow-scripts");
                opaque = !allows("allow-same-origin");
            }
            if matches!(url.as_str(), "about:blank" | "about:srcdoc") {
                origin.clone_from(&doc.origin);
                referrer.clone_from(&doc.referrer);
                inherited = Some((doc.token, self.tree.base_uri(doc.node)));
            }
        }
        let token = if opaque {
            origin = "null".into();
            realm
        } else if let Some((token, _)) = &inherited {
            *token
        } else {
            self.loading
                .documents
                .values()
                .find(|d| d.root == root && origin != "null" && d.origin == origin)
                .map_or(realm, |d| d.token)
        };
        let initial = snapshot.initial;
        let (document_id, history_entry_id, window_name) = if let Some((_, frame)) = parent {
            let push =
                !initial && frame_history_mode == Some(pyv8c_web::dom::document::HistoryMode::Push);
            let (doc_id, entry_id) =
                history
                    .inner
                    .commit_frame(frame.key(), url.clone(), doc_referrer.clone(), push);
            // The context takes its initial name from its container. Later
            // attribute writes do not rename an existing browsing context.
            let name = self
                .loading
                .child(frame)
                .map(|child| self.loading.window_name(child.active))
                .unwrap_or_else(|| self.tree[frame].attr("name").unwrap_or_default());
            (doc_id, entry_id, name.to_owned())
        } else {
            history.pending_top_nav = None;
            let (doc_id, entry_id) = if initial {
                history.top_window_name = (String::new(), String::new());
                history.inner.reset_initial_blank(url.clone())
            } else {
                history.inner.commit_top(
                    url.clone(),
                    doc_referrer.clone(),
                    history_mode,
                    history_target_id,
                )
            };
            let wname = if !initial && origin != "null" && history.top_window_name.0 == origin {
                history.top_window_name.1.clone()
            } else {
                history.top_window_name = (
                    if origin == "null" {
                        String::new()
                    } else {
                        origin.clone()
                    },
                    String::new(),
                );
                String::new()
            };
            (doc_id, entry_id, wname)
        };
        let (node, phase) = if initial {
            let node = self.tree.mount(snapshot);
            self.tree.ready(node, 2)?;
            (node, Phase::Idle)
        } else {
            let (node, parser) = self.tree.begin_mount(snapshot);
            (node, Phase::Parsing(parser))
        };
        if let Some((_, base)) = inherited {
            self.tree.set_fallback_base(node, base);
        }
        if let Some((owner, frame)) = parent {
            self.loading.frames.insert(
                frame,
                Child {
                    parent: owner,
                    active: realm,
                    ticket: None,
                    waiting: !initial,
                },
            );
        }
        self.loading.documents.insert(
            realm,
            Document {
                node,
                location: None,
                parent,
                root,
                token,
                origin,
                referrer,
                document_referrer: doc_referrer,
                document_id,
                history_entry_id,
                completely_loaded: initial,
                window_name,
                allow_scripts,
                phase,
                scripts: Default::default(),
                stylesheets: Default::default(),
                current: vec![],
                commits: VecDeque::new(),
                notify_dom_content_loaded: false,
                notify: false,
            },
        );
        Some(node)
    }
    pub(crate) fn document_meta(&self, realm: Realm) -> Option<(&str, &str)> {
        let doc = self.loading.documents.get(&realm)?;
        let url = self.tree.document_url(doc.node)?;
        Some((url, doc.origin.as_str()))
    }
    pub(crate) fn selector_matches(&self, realm: Realm, selector: &str) -> Result<bool, String> {
        let Some(doc) = self.loading.documents.get(&realm) else {
            return Err("No mounted document".into());
        };
        self.tree
            .selector_matches(doc.node, selector)
            .map_err(|error| format!("{}: {}", error.name(), error.message()))
    }
}
impl Loading {
    pub(crate) fn root(&self, realm: Realm) -> Realm {
        self.documents.get(&realm).map_or(realm, |d| d.root)
    }
    pub(crate) fn document_node(&self, realm: Realm) -> Option<NodeId> {
        self.documents.get(&realm).map(|d| d.node)
    }
    pub(crate) fn document_history(&self, realm: Realm) -> Option<(u64, u64)> {
        let d = self.documents.get(&realm)?;
        Some((d.document_id, d.history_entry_id))
    }
    pub(crate) fn set_history_entry_id(&mut self, realm: Realm, entry_id: u64) {
        if let Some(d) = self.documents.get_mut(&realm) {
            d.history_entry_id = entry_id;
        }
    }
    pub(crate) fn completely_loaded(&self, realm: Realm) -> bool {
        self.documents
            .get(&realm)
            .is_some_and(|d| d.completely_loaded)
    }
    pub(crate) fn frame_by_key(&self, frame_key: u64) -> Option<(NodeId, Realm)> {
        self.frames
            .iter()
            .find(|(node, _)| node.key() == frame_key)
            .map(|(&node, child)| (node, child.parent))
    }
    pub(crate) fn token(&self, realm: Realm) -> Option<u32> {
        self.documents.get(&realm).map(|d| d.token)
    }
    pub(crate) fn serialized_origin(&self, realm: Realm) -> Option<&str> {
        self.documents.get(&realm).map(|doc| doc.origin.as_str())
    }
    pub(crate) fn referrer(&self, realm: Realm) -> Option<&str> {
        self.documents.get(&realm).map(|doc| doc.referrer.as_str())
    }
    pub(crate) fn origin(&self, realm: Realm) -> Option<&str> {
        let doc = self.documents.get(&realm)?;
        Some(if doc.origin == "null" {
            "null"
        } else {
            &doc.referrer
        })
    }
    pub(crate) fn is_secure_context(&self, mut realm: Realm) -> bool {
        while let Some(doc) = self.documents.get(&realm) {
            if doc.origin == "null" {
                return false;
            }
            let Ok(url) = resolve(&doc.origin, None) else {
                return false;
            };
            let secure = url.scheme() == "https"
                || url.host_str().is_some_and(|host| {
                    host.eq_ignore_ascii_case("localhost")
                        || host.to_ascii_lowercase().ends_with(".localhost")
                        || host
                            .parse::<std::net::IpAddr>()
                            .is_ok_and(|ip| ip.is_loopback())
                        || host == "[::1]"
                });
            if !secure {
                return false;
            }
            if let Some((parent, _)) = doc.parent {
                realm = parent;
            } else {
                return true;
            }
        }
        false
    }
    pub(crate) fn window_name(&self, realm: Realm) -> &str {
        self.documents
            .get(&realm)
            .map_or("", |d| d.window_name.as_str())
    }
    pub(crate) fn set_window_name(&mut self, realm: Realm, name: String) {
        if let Some(doc) = self.documents.get_mut(&realm) {
            doc.window_name = name;
        }
    }
    pub(crate) fn document_domain(&self, tree: &pyv8c_web::dom::tree::Tree, doc: NodeId) -> String {
        let Some(realm) = self.owner(doc) else {
            return tree.document_inherited_domain(doc).to_owned();
        };
        let Some(entry) = self.documents.get(&realm) else {
            return String::new();
        };
        if entry.origin == "null" {
            return String::new();
        }
        resolve(&entry.origin, None)
            .ok()
            .filter(|u| matches!(u.scheme(), "http" | "https"))
            .and_then(|u| u.host_str().map(str::to_owned))
            .unwrap_or_default()
    }
    pub(crate) fn document_referrer(&self, doc: NodeId) -> String {
        let Some(realm) = self.owner(doc) else {
            return String::new();
        };
        let Some(entry) = self.documents.get(&realm) else {
            return String::new();
        };
        let Some((parent, _)) = entry.parent else {
            return entry.document_referrer.clone();
        };
        if !entry.document_referrer.is_empty() {
            return entry.document_referrer.clone();
        }
        let Some(pdoc) = self.documents.get(&parent) else {
            return String::new();
        };
        if pdoc.origin == "null" {
            return String::new();
        }
        resolve(&pdoc.referrer, None)
            .ok()
            .filter(|u| matches!(u.scheme(), "http" | "https"))
            .map(|mut u| {
                u.set_fragment(None);
                u.into()
            })
            .unwrap_or_default()
    }
    pub(crate) fn frame_path(&self, doc: NodeId) -> Option<Vec<NodeId>> {
        let mut current = self.owner(doc)?;
        let mut path = vec![];
        while let Some((parent, frame)) = self.documents.get(&current)?.parent {
            if self.frames.get(&frame)?.active != current {
                return None;
            }
            path.push(frame);
            current = parent;
        }
        Some(path)
    }
    pub(crate) fn owner(&self, node: NodeId) -> Option<Realm> {
        self.documents
            .iter()
            .find_map(|(&realm, d)| (d.node == node).then_some(realm))
    }
    fn waiting(&self, realm: Realm) -> bool {
        self.frames
            .values()
            .any(|child| child.parent == realm && child.waiting)
    }
    pub(crate) fn runnable(&self, realm: Realm) -> bool {
        let Some(doc) = self.documents.get(&realm) else {
            return false;
        };
        !doc.commits.is_empty()
            || doc.scripts.available()
            || doc.stylesheets.available()
            || doc.advanceable(matches!(doc.phase, Phase::Children) && self.waiting(realm))
    }
    pub(crate) fn take_dom_content_loaded(&mut self, root: Realm) -> bool {
        self.documents
            .get_mut(&root)
            .is_some_and(|doc| std::mem::take(&mut doc.notify_dom_content_loaded))
    }
    pub(crate) fn take_success(&mut self, root: Realm) -> bool {
        self.documents
            .get_mut(&root)
            .is_some_and(|doc| std::mem::take(&mut doc.notify))
    }
    fn cancel(&mut self, ticket: Ticket) {
        if self.requests.remove(&ticket).is_none() {
            return;
        }
        if let Some(index) = self
            .outgoing
            .iter()
            .position(|command| command.ticket == ticket)
        {
            self.outgoing.remove(index);
        } else {
            self.outgoing
                .push(crate::bridge::resources::Command::cancel(ticket));
        }
    }
    fn stop_requests(&mut self, realm: Realm) {
        let ids = self
            .requests
            .iter()
            .filter_map(|(&id, &(owner, _))| (owner == realm).then_some(id))
            .collect::<Vec<_>>();
        for id in ids {
            self.cancel(id);
        }
    }
    pub(crate) fn retire(&mut self, realm: Realm, tree: &mut pyv8c_web::dom::tree::Tree) {
        let Some(doc) = self.documents.remove(&realm) else {
            return;
        };
        tree.clear_layout(doc.node);
        self.sync_effects.retain(|(r, _)| *r != realm);
        if let Some((_, frame)) = doc.parent {
            self.stop_requests(realm);
            if self
                .frames
                .get(&frame)
                .is_some_and(|child| child.active == realm)
            {
                self.frames.remove(&frame);
            }
        } else {
            self.outgoing.clear();
            self.requests.retain(|_, (id, _)| *id != realm);
        }
    }
    pub(crate) fn complete(
        &mut self,
        ticket: Ticket,
        response: Option<(u32, &str, &str)>,
        body: &[u8],
    ) -> bool {
        let Some((realm, destination)) = self.requests.remove(&ticket) else {
            return false;
        };
        let Some(doc) = self.documents.get_mut(&realm) else {
            return true;
        };
        match destination {
            Destination::Script(_) | Destination::Style(_) => {
                let source = response
                    .filter(|(status, _, _)| (200..300).contains(status))
                    .filter(|_| match &destination {
                        Destination::Script(metadata) => integrity::matches(metadata, body),
                        _ => true,
                    })
                    .map(|(_, url, kind)| {
                        (
                            url.to_owned(),
                            String::from_utf8_lossy(
                                body.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(body),
                            )
                            .into_owned(),
                            kind != "opaque",
                        )
                    });
                if let Destination::Style(node) = destination {
                    doc.stylesheets.complete(node, source);
                } else {
                    doc.scripts.complete(ticket, source.map(|(u, s, _)| (u, s)));
                }
            }
            Destination::Frame(node, history_mode) => {
                let snapshot = response
                    .and_then(|_| serde_json::from_slice::<Snapshot>(body).ok())
                    .filter(Snapshot::is_valid);
                doc.commits
                    .push_back((node, ticket, snapshot, history_mode));
            }
        }
        true
    }
}
#[unsafe(no_mangle)]
extern "C" fn bindings_cancel_load(session: &mut Session, root: Realm, realm: Realm) -> bool {
    crate::diagnostics::runtime_log!(crate::diagnostics::Reporter::for_session(session), 1, "document.load.cancelled", {"realm":realm,"root":root});
    let load = &mut session.dom.loading;
    if load.root(realm) != root {
        return false;
    }
    load.stop_requests(realm);
    for child in load
        .frames
        .values_mut()
        .filter(|child| child.parent == realm)
    {
        child.waiting = false;
        child.ticket = None;
    }
    if let Some(d) = load.documents.get_mut(&realm) {
        d.cancel();
    }
    session
        .modules
        .cancel_script_loads(realm, &mut session.dom.loading.outgoing);
    true
}

use crate::diagnostics::{Failure, Reporter};
#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_mount(
    s: &mut Session,
    realm: u32,
    global: u64,
    bytes: *const u8,
    len: usize,
    out: &mut Output,
) -> bool {
    Reporter::for_session(s)
        .run("mount", || {
            if global == 0 {
                return Err(Failure::Input("missing global handle"));
            }
            if !s.timelines.contains_key(&realm) {
                return Err(Failure::Stale("mount Realm"));
            }
            let snapshot = if len == 0 {
                None
            } else {
                if bytes.is_null() || len > isize::MAX as usize {
                    return Err(Failure::Input("snapshot buffer"));
                }
                let doc: Snapshot =
                    serde_json::from_slice(unsafe { std::slice::from_raw_parts(bytes, len) })
                        .map_err(|_| Failure::Input("snapshot JSON"))?;
                if !doc.is_valid() {
                    return Err(Failure::Input("snapshot structure"));
                }
                Some(doc)
            };
            let child = snapshot.is_none();
            s.dom.graph.links.clear();
            let id = s
                .dom
                .mount(realm, snapshot, &mut s.history)
                .ok_or(Failure::Contract("document mount"))?;
            crate::diagnostics::runtime_log!(Reporter::for_session(s), 1, "document.mounted", {"realm":realm,"document":format!("{id:?}"),"iframe":child});
            *out = s.expose(id).ok_or(Failure::Contract("document wrapper"))?;
            s.timelines
                .get_mut(&realm)
                .ok_or(Failure::Stale("mount Realm"))?
                .window = Some((global, out.handle));
            s.finish_links(out)
                .ok_or(Failure::Contract("document links"))?;
            Ok(())
        })
        .is_some()
}
#[unsafe(no_mangle)]
extern "C" fn bindings_document_meta(
    s: &Session,
    realm: u32,
    sink: Option<unsafe extern "C" fn(*mut std::ffi::c_void, *const u8, usize)>,
    data: *mut std::ffi::c_void,
) -> bool {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Some(sink) = sink else { return false };
        let Some((url, origin)) = s.dom.document_meta(realm) else {
            return false;
        };
        let Ok(json) = serde_json::to_string(&serde_json::json!({
            "url": url,
            "origin": origin,
        })) else {
            return false;
        };
        unsafe { sink(data, json.as_ptr(), json.len()) };
        true
    }))
    .unwrap_or(false)
}
#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_selector_matches(
    s: &Session,
    realm: u32,
    selector: *const u8,
    len: usize,
    sink: Option<unsafe extern "C" fn(*mut std::ffi::c_void, *const u8, usize)>,
    data: *mut std::ffi::c_void,
) -> i32 {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Some(sink) = sink else { return -1 };
        if len > isize::MAX as usize || (len != 0 && selector.is_null()) {
            let msg = "Invalid selector buffer";
            unsafe { sink(data, msg.as_ptr(), msg.len()) };
            return -1;
        }
        let bytes = if len == 0 {
            &[][..]
        } else {
            unsafe { std::slice::from_raw_parts(selector, len) }
        };
        let Ok(text) = std::str::from_utf8(bytes) else {
            let msg = "Invalid UTF-8 selector";
            unsafe { sink(data, msg.as_ptr(), msg.len()) };
            return -1;
        };
        match s.dom.selector_matches(realm, text) {
            Ok(true) => 1,
            Ok(false) => 0,
            Err(msg) => {
                unsafe { sink(data, msg.as_ptr(), msg.len()) };
                -1
            }
        }
    }))
    .unwrap_or(-1)
}
