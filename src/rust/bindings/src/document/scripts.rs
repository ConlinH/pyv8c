//! Classic script preparation. Parser blocking, defer, explicitly ordered
//! dynamic scripts and completion-order scripts have distinct eligibility.
use super::*;
use crate::diagnostics::{Reporter, runtime_log};

#[derive(Default)]
pub(super) struct Scripts {
    blocking: Option<Ticket>,
    deferred: VecDeque<Ticket>,
    ordered: VecDeque<Ticket>,
    asynchronous: VecDeque<Ticket>,
    pending: HashMap<Ticket, (NodeId, bool)>, // node and external (needs a load event)
    results: HashMap<Ticket, Option<Source>>,
}
impl Scripts {
    pub fn complete(&mut self, ticket: Ticket, source: Option<Source>) {
        if self.blocking != Some(ticket)
            && !self.deferred.contains(&ticket)
            && !self.ordered.contains(&ticket)
        {
            self.asynchronous.push_back(ticket);
        }
        self.results.insert(ticket, source);
    }
    pub fn empty(&self) -> bool {
        self.pending.is_empty()
    }
    pub fn available(&self) -> bool {
        !self.asynchronous.is_empty()
            || self
                .ordered
                .front()
                .is_some_and(|id| self.results.contains_key(id))
    }
    pub fn unblocked(&self, styles_ready: bool) -> bool {
        self.blocking
            .is_none_or(|id| styles_ready && self.results.contains_key(&id))
    }
    pub fn deferred_ready(&self, styles_ready: bool) -> bool {
        self.deferred
            .front()
            .is_none_or(|id| styles_ready && self.results.contains_key(id))
    }
    pub fn next(
        &mut self,
        realm: Realm,
        deferred: bool,
        styles_ready: bool,
        run: &mut Run,
    ) -> bool {
        let ticket = if let Some(id) = self
            .blocking
            .filter(|id| styles_ready && self.results.contains_key(id))
        {
            self.blocking = None;
            id
        } else if deferred
            && styles_ready
            && self
                .deferred
                .front()
                .is_some_and(|id| self.results.contains_key(id))
        {
            self.deferred.pop_front().unwrap()
        } else if self
            .ordered
            .front()
            .is_some_and(|id| self.results.contains_key(id))
        {
            self.ordered.pop_front().unwrap()
        } else if let Some(id) = self.asynchronous.pop_front() {
            id
        } else {
            return false;
        };
        let (node, external) = self.pending.remove(&ticket).unwrap();
        run.push(Operation::Release(realm, node, ticket));
        if let Some((url, source)) = self.results.remove(&ticket).flatten() {
            if external {
                run.push(Operation::Dispatch(realm, node, c"load"));
            }
            run.push(Operation::Script(realm, node, url, source));
        } else {
            run.push(Operation::Dispatch(realm, node, c"error"));
        }
        true
    }
}
impl Session {
    pub(super) fn prepare_script(
        &mut self,
        realm: Realm,
        node: NodeId,
        parser: bool,
        run: &mut Run,
    ) {
        let reporter = Reporter::for_session(self);
        let id = self.allocate_id();
        let service = &mut self.dom;
        let tree = &mut service.tree;
        let Some(doc) = service.loading.documents.get_mut(&realm) else {
            return;
        };
        if !tree.connected(node) || tree.document(node) != doc.node || tree.script_started(node) {
            return;
        }
        let kind = tree[node]
            .attr("type")
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if !matches!(
            kind.as_str(),
            "" | "text/javascript"
                | "application/javascript"
                | "application/ecmascript"
                | "text/ecmascript"
                | "application/x-javascript"
                | "application/x-ecmascript"
                | "text/javascript1.0"
                | "text/javascript1.1"
                | "text/javascript1.2"
                | "text/javascript1.3"
                | "text/javascript1.4"
                | "text/javascript1.5"
                | "text/jscript"
                | "text/livescript"
                | "text/x-ecmascript"
                | "text/x-javascript"
        ) {
            return;
        }
        let src = tree[node].attr("src").map(str::to_owned);
        let text = if src.is_none() {
            let text = tree.script_text(node);
            if text.is_empty() {
                return;
            }
            text
        } else {
            String::new()
        };
        runtime_log!(reporter, 1, "script.prepared", {"realm":realm,"node":format!("{node:?}"),"ticket":id,"external":src.is_some(),"parser":parser,"async":tree.script_async(node),"defer":tree[node].attr("defer").is_some(),"allowed":doc.allow_scripts});
        tree.mark_script_started(node);
        // This runtime does not load module scripts, so classic nomodule
        // scripts are its fallback path rather than something to suppress.
        if !doc.allow_scripts {
            return;
        }
        let Some(src) = src else {
            let url = tree.document_url(doc.node).unwrap_or_default().to_owned();
            if parser && doc.stylesheets.blocking() {
                doc.scripts.blocking = Some(id);
                doc.scripts.pending.insert(id, (node, false));
                doc.scripts.complete(id, Some((url, text)));
                run.push(Operation::Retain(realm, node, id));
            } else {
                run.push(Operation::Script(realm, node, url, text));
            }
            return;
        };
        let scripts = &mut doc.scripts;
        if !tree.script_async(node) {
            if !parser {
                scripts.ordered.push_back(id);
            } else if tree[node].attr("defer").is_some() {
                scripts.deferred.push_back(id);
            } else {
                scripts.blocking = Some(id);
            }
        }
        scripts.pending.insert(id, (node, true));
        run.push(Operation::Retain(realm, node, id));
        if src.trim().is_empty() {
            scripts.complete(id, None);
            return;
        }
        let Ok(url) = resolve(&src, Some(&tree.base_uri(node))) else {
            scripts.complete(id, None);
            return;
        };
        match url.scheme() {
            "data" => {
                let source = pyv8c_web::network::http::decode_data_url(url.as_str()).map(|bytes| {
                    let body = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
                    (url.into(), String::from_utf8_lossy(body).into_owned())
                });
                scripts.complete(id, source);
            }
            "blob" => {
                let content = self
                    .timelines
                    .get(&realm)
                    .and_then(|t| t.object_urls.acquire(url.as_str()));
                scripts.complete(
                    id,
                    content.map(|blob| {
                        (
                            url.into(),
                            String::from_utf8_lossy(blob.bytes()).into_owned(),
                        )
                    }),
                );
            }
            "http" | "https" if !src.trim().is_empty() => {
                let command = crate::bridge::resources::Command::document(
                    id,
                    crate::resource_abi::SCRIPT,
                    url.into(),
                    doc.referrer.clone(),
                );
                service
                    .loading
                    .requests
                    .insert(id, (realm, Destination::Script));
                service.loading.outgoing.push(command);
            }
            _ => scripts.complete(id, None),
        }
    }
}
