//! Frame identity survives document replacement, but not DOM removal.
use super::*;
use crate::diagnostics::{Reporter, runtime_log};
use crate::plan::access::PropertyView;
use pyv8c_web::exception::DomException;

pub(super) struct Child {
    pub parent: Realm,
    pub active: Realm,
    pub ticket: Option<Ticket>,
    pub waiting: bool,
}
pub(super) struct Mount {
    pub parent: Realm,
    pub node: NodeId,
    pub snapshot: Snapshot,
}
impl Loading {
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
    fn length(&self, realm: Realm) -> u32 {
        self.frames.values().filter(|c| c.parent == realm).count() as u32
    }
}
impl Services {
    pub(in crate::service) fn location_url(&self, realm: Realm) -> Option<&str> {
        self.tree
            .document_url(self.loading.documents.get(&realm)?.node)
    }
}
impl Session {
    // Both Window and Document expose the same live wrapper. A replacement
    // document gets a new identity even when its WindowProxy is reused.
    pub(in crate::service) fn location(&mut self, realm: Realm) -> Option<Output> {
        let Some(doc) = self.services.loading.documents.get(&realm) else {
            return self.output(Value::Null);
        };
        let brand = self.class_id("Location")?;
        let handle = if let Some(id) = doc.location.filter(|id| self.objects.contains_key(id)) {
            id
        } else {
            let anchor = *self.services.graph.pins.get(&doc.node)?;
            let id = self.insert(pyv8c_web::Object::location(realm, doc.node));
            self.services.loading.documents.get_mut(&realm)?.location = Some(id);
            self.services
                .graph
                .retain(id, anchor, crate::service::graph::Edge::SameObject);
            id
        };
        Some(Output {
            kind: Kind::Object,
            brand,
            handle,
            ..Default::default()
        })
    }
    pub(in crate::service) fn navigate_location(
        &mut self,
        caller: Realm,
        target: Realm,
        input: &str,
    ) -> Option<Output> {
        let load = &self.services.loading;
        let (Some(from), Some(to)) = (load.documents.get(&caller), load.documents.get(&target))
        else {
            return Some(Output::default());
        };
        // A cross-origin child cannot redirect its ancestors. Only navigate
        // live descendants, never a new occupant of a stale Location.
        let mut ancestor = target;
        while ancestor != caller {
            let Some((parent, _)) = load.documents.get(&ancestor).and_then(|d| d.parent) else {
                return self.output(denied());
            };
            ancestor = parent;
        }
        let Some((parent, node)) = to.parent else {
            return self.output(Value::Throw(DomException::new(
                "Top-level script navigation is unavailable".into(),
                "NotSupportedError".into(),
            )));
        };
        if !load.frames.get(&node).is_some_and(|f| f.active == target) {
            return Some(Output::default());
        }
        let Ok(url) = resolve(input, Some(&self.services.tree.base_uri(from.node))) else {
            return self.output(Value::Throw(DomException::new(
                "Invalid navigation URL".into(),
                "SyntaxError".into(),
            )));
        };
        if !matches!(url.scheme(), "http" | "https") {
            return self.output(denied());
        }
        self.request_frame(parent, node, url.into(), None, from.referrer.clone(), false);
        Some(Output::default())
    }
    pub(super) fn prepare_frame(&mut self, realm: Realm, node: NodeId, run: &mut Run) {
        let reporter = Reporter::for_session(self);
        let tree = &self.services.tree;
        let load = &self.services.loading;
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
        let tree = &self.services.tree;
        let Some(doc) = self.services.loading.documents.get(&realm) else {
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
        self.request_frame(
            realm,
            node,
            url,
            srcdoc.map(str::to_owned),
            doc.referrer.clone(),
            initial,
        );
    }
    fn request_frame(
        &mut self,
        realm: Realm,
        node: NodeId,
        url: String,
        srcdoc: Option<String>,
        referrer: String,
        initial: bool,
    ) {
        let reporter = Reporter::for_session(self);
        let id = self.allocate_id();
        let load = &mut self.services.loading;
        let Some(frame) = load.frames.get_mut(&node).filter(|f| f.parent == realm) else {
            return;
        };
        if let Some(old) = frame.ticket.take() {
            load.cancel(old);
        }
        runtime_log!(reporter, 1, "iframe.navigation.started", {"parent_realm":realm,"node":format!("{node:?}"),"ticket":id,"source":if srcdoc.is_some(){"srcdoc"}else{"src"},"url":pyv8c_web::http::diagnostic_url(&url),"initial":initial});
        let frame = load.frames.get_mut(&node).unwrap();
        frame.waiting = true;
        frame.ticket = Some(id);
        let mut command = crate::resources::Command::document(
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
        load.requests.insert(id, (realm, Destination::Frame(node)));
        load.outgoing.push(command);
    }
    pub(in crate::service) fn frame_property(&self, handle: u64, key: &str) -> Option<Output> {
        let node = *self.services.graph.nodes.get(&handle)?;
        let load = &self.services.loading;
        let reply = match key {
            "defaultView" => load.owner(node).map(|id| (Kind::Window, id)),
            _ => load.frames.get(&node).and_then(|c| {
                if key == "contentWindow" {
                    Some((Kind::Window, c.active))
                } else if load.same_origin(c.parent, c.active) {
                    Some((Kind::Document, c.active))
                } else {
                    None
                }
            }),
        };
        Some(reply.map_or_else(
            || Output {
                kind: Kind::Null,
                ..Default::default()
            },
            |(kind, id)| Output {
                kind,
                handle: id as u64,
                ..Default::default()
            },
        ))
    }
    pub(in crate::service) fn window_property(&self, realm: Realm, key: &str) -> Option<Value> {
        let load = &self.services.loading;
        let value = match key {
            "opener" => Value::Null,
            // Embedded windows have no independent UI or script-opened top level.
            "blur" | "focus" | "close" => Value::Undefined,
            "length" => Value::Number(load.length(realm).into()),
            "closed" => Value::Bool(!self.timelines.contains_key(&realm)),
            "frameElement" => load
                .documents
                .get(&realm)
                .and_then(|d| d.parent)
                .filter(|&(p, _)| load.same_origin(p, realm))
                .map_or(Value::Null, |(_, n)| Value::Node(n)),
            _ => return None,
        };
        Some(value)
    }
}
#[unsafe(no_mangle)]
extern "C" fn bindings_retire_child(s: &Session, root: Realm) -> Realm {
    s.services
        .loading
        .frames
        .values()
        .find(|f| f.parent == root)
        .map_or(0, |f| f.active)
}
#[unsafe(no_mangle)]
extern "C" fn bindings_origin_token(s: &Session, realm: Realm) -> Realm {
    s.services
        .loading
        .documents
        .get(&realm)
        .map_or(realm, |d| d.token)
}
#[unsafe(no_mangle)]
extern "C" fn bindings_global_realm(s: &Session, realm: Realm, slot: u32) -> Realm {
    s.plan.slots.get(slot as usize).map_or(0, |v| {
        s.services.loading.global(realm, s.plan.name(v.member))
    })
}
#[unsafe(no_mangle)]
extern "C" fn bindings_child(s: &Session, realm: Realm, index: u32) -> Realm {
    let load = &s.services.loading;
    if index == u32::MAX {
        return load.length(realm);
    }
    let Some(doc) = load.documents.get(&realm) else {
        return 0;
    };
    s.services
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
        let load = &s.services.loading;
        let tree = &s.services.tree;
        let root = load.documents.get(&realm)?.node;
        tree.subtree(root).find_map(|node| {
            let frame = load.frames.get(&node)?;
            (frame.parent == realm && tree[node].attr("name") == Some(key))
                .then(|| PropertyView::child(frame.active, false))
        })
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
