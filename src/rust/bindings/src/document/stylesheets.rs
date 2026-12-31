//! A pending sheet delays load. Only matching parser-inserted sheets delay
//! classic parser scripts. Keep the ticket until the owner commits or cancels
//! the response, so replacing href can also discard an already queued result.
use super::*;
use pyv8c_web::dom::tree::Tree;

type LoadedSheet = (String, String, bool);

struct PendingStyle {
    ticket: Ticket,
    blocking: bool,
    url: Option<String>,
    same_origin: bool,
}

#[derive(Default)]
pub(super) struct Stylesheets {
    pending: HashMap<NodeId, PendingStyle>,
    ready: VecDeque<(NodeId, Option<LoadedSheet>)>,
}
impl Stylesheets {
    pub fn empty(&self) -> bool {
        self.pending.is_empty()
    }
    pub fn available(&self) -> bool {
        !self.ready.is_empty()
    }
    pub fn blocking(&self) -> bool {
        self.pending.values().any(|entry| entry.blocking)
    }
    pub fn complete(&mut self, node: NodeId, source: Option<(String, String, bool)>) {
        self.ready.push_back((node, source));
    }
    fn remove(&mut self, node: NodeId) -> Option<Ticket> {
        let entry = self.pending.remove(&node)?;
        self.ready.retain(|(n, _)| *n != node);
        Some(entry.ticket)
    }
    pub fn next(&mut self, tree: &mut Tree, doc: NodeId, realm: Realm, run: &mut Run) -> bool {
        let Some((node, source)) = self.ready.pop_front() else {
            return false;
        };
        if let Some(entry) = self.pending.remove(&node)
            && tree.connected(node)
            && tree.document(node) == doc
        {
            let event = if let Some((url, text, origin_clean)) = source {
                tree.install_stylesheet(node, url, text, origin_clean);
                c"load"
            } else {
                // Chrome still attaches an empty stylesheet on failed stylesheet loads
                // (origin-clean for same-origin errors, opaque for cross-origin errors).
                if let Some(url) = entry.url {
                    tree.install_stylesheet(node, url, String::new(), entry.same_origin);
                }
                c"error"
            };
            run.push(Operation::Dispatch(realm, node, event));
        }
        true
    }
}

impl DomState {
    pub(super) fn detach_link(&mut self, node: NodeId) {
        // The node may be gone, or may already belong to a different document.
        // Ticket lookup only uses its generation-checked identity.
        if let Some(ticket) = self
            .loading
            .documents
            .values_mut()
            .find_map(|doc| doc.stylesheets.remove(node))
        {
            self.loading.cancel(ticket);
        }
        if self.tree.contains_id(node) {
            self.tree.clear_stylesheet(node);
        }
    }
}

impl Session {
    pub(super) fn prepare_link(&mut self, node: NodeId, parser: bool) {
        if !parser {
            self.dom.detach_link(node);
        }
        let id = self.allocate_id();
        let tree = &self.dom.tree;
        if !tree.connected(node) {
            return;
        }
        let Some(realm) = self.dom.loading.owner(tree.document(node)) else {
            return;
        };
        let link = &tree[node];
        let rel = |kind: &str| {
            link.attr("rel")
                .unwrap_or_default()
                .split_ascii_whitespace()
                .any(|token| token.eq_ignore_ascii_case(kind))
        };
        let href = link.attr("href").unwrap_or_default().trim_ascii();
        let mime = link.attr("type").unwrap_or_default().trim_ascii();
        if href.is_empty()
            || !rel("stylesheet")
            || rel("alternate")
            || link.attr("disabled").is_some()
            || (!mime.is_empty() && !mime.eq_ignore_ascii_case("text/css"))
        {
            return;
        }
        let url = resolve(href, Some(&tree.base_uri(node)))
            .ok()
            .filter(|url| matches!(url.scheme(), "http" | "https"));
        let crossorigin = link.attr("crossorigin").map(str::to_owned);
        let blocking = parser
            && (link.attr("media").is_none()
                || self
                    .dom
                    .viewport(node)
                    .is_some_and(|v| self.dom.tree.media_matches(node, v)));
        let load = &mut self.dom.loading;
        let doc = load.documents.get_mut(&realm).unwrap();
        let same_origin = url
            .as_ref()
            .is_some_and(|u| u.origin().ascii_serialization() == doc.origin);
        doc.stylesheets.pending.insert(
            node,
            PendingStyle {
                ticket: id,
                blocking,
                url: url.as_ref().map(|u| u.as_str().to_owned()),
                same_origin,
            },
        );
        let Some(url) = url else {
            doc.stylesheets.complete(node, None);
            return;
        };
        let mut command = crate::bridge::resources::Command::document(
            id,
            crate::resource_abi::STYLE,
            url.into(),
            doc.referrer.clone(),
        );
        if let Some(crossorigin) = crossorigin {
            command.mode = "cors".into();
            command.credentials = if crossorigin.eq_ignore_ascii_case("use-credentials") {
                "include"
            } else {
                "same-origin"
            }
            .into();
        }
        load.requests.insert(id, (realm, Destination::Style(node)));
        load.outgoing.push(command);
    }
}
