//! A pending sheet delays load. Only matching parser-inserted sheets delay
//! classic parser scripts. Keep the ticket until the owner commits or cancels
//! the response, so replacing href can also discard an already queued result.
use super::*;
use pyv8c_web::dom::tree::Tree;

#[derive(Default)]
pub(super) struct Stylesheets {
    pending: HashMap<NodeId, (Ticket, bool)>,
    ready: VecDeque<(NodeId, Option<Source>)>,
}
impl Stylesheets {
    pub fn empty(&self) -> bool {
        self.pending.is_empty()
    }
    pub fn available(&self) -> bool {
        !self.ready.is_empty()
    }
    pub fn blocking(&self) -> bool {
        self.pending.values().any(|&(_, blocks)| blocks)
    }
    pub fn complete(&mut self, node: NodeId, source: Option<Source>) {
        self.ready.push_back((node, source));
    }
    fn remove(&mut self, node: NodeId) -> Option<Ticket> {
        let (ticket, _) = self.pending.remove(&node)?;
        self.ready.retain(|(n, _)| *n != node);
        Some(ticket)
    }
    pub fn next(&mut self, tree: &mut Tree, doc: NodeId, realm: Realm, run: &mut Run) -> bool {
        let Some((node, source)) = self.ready.pop_front() else {
            return false;
        };
        if self.pending.remove(&node).is_some()
            && tree.connected(node)
            && tree.document(node) == doc
        {
            let event = if let Some((url, text)) = source {
                tree.install_stylesheet(node, url, text);
                c"load"
            } else {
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
        let blocking = parser
            && (link.attr("media").is_none()
                || self
                    .dom
                    .viewport(node)
                    .is_some_and(|v| self.dom.tree.media_matches(node, v)));
        let load = &mut self.dom.loading;
        let doc = load.documents.get_mut(&realm).unwrap();
        doc.stylesheets.pending.insert(node, (id, blocking));
        let Some(url) = url else {
            doc.stylesheets.complete(node, None);
            return;
        };
        let command = crate::bridge::resources::Command::document(
            id,
            crate::resource_abi::STYLE,
            url.into(),
            doc.referrer.clone(),
        );
        load.requests.insert(id, (realm, Destination::Style(node)));
        load.outgoing.push(command);
    }
}
