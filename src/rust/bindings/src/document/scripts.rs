//! Classic, module, and importmap script preparation. Parser blocking, defer,
//! explicitly ordered dynamic scripts and completion-order scripts have distinct eligibility.
use super::{modules::GraphOutcome, *};
use crate::diagnostics::{Reporter, runtime_log};
use pyv8c_web::runtime::import_map::ImportMapError;

enum ScriptResult {
    Classic(Option<Source>),
    Module(GraphOutcome),
}

enum ScriptType {
    Classic,
    Module,
    ImportMap,
}

#[derive(Default)]
pub(super) struct Scripts {
    blocking: Option<Ticket>,
    deferred: VecDeque<Ticket>,
    ordered: VecDeque<Ticket>,
    asynchronous: VecDeque<Ticket>,
    pending: HashMap<Ticket, (NodeId, bool)>, // node and external (needs a load event)
    results: HashMap<Ticket, ScriptResult>,
}
impl Scripts {
    pub fn complete(&mut self, ticket: Ticket, source: Option<Source>) {
        if self.blocking != Some(ticket)
            && !self.deferred.contains(&ticket)
            && !self.ordered.contains(&ticket)
        {
            self.asynchronous.push_back(ticket);
        }
        self.results.insert(ticket, ScriptResult::Classic(source));
    }
    pub fn complete_module(&mut self, ticket: Ticket, outcome: GraphOutcome) {
        if !self.pending.contains_key(&ticket) || self.results.contains_key(&ticket) {
            return;
        }
        if self.blocking != Some(ticket)
            && !self.deferred.contains(&ticket)
            && !self.ordered.contains(&ticket)
        {
            self.asynchronous.push_back(ticket);
        }
        self.results.insert(ticket, ScriptResult::Module(outcome));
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
        match self.results.remove(&ticket) {
            Some(ScriptResult::Classic(Some((url, source)))) => {
                if external {
                    run.push(Operation::Dispatch(realm, node, c"load"));
                }
                run.push(Operation::Script(realm, node, url, source, external));
            }
            Some(ScriptResult::Classic(None)) | None => {
                run.push(Operation::Dispatch(realm, node, c"error"));
            }
            Some(ScriptResult::Module(outcome)) => match outcome {
                GraphOutcome::FetchFailed(_) | GraphOutcome::Pending => {
                    run.push(Operation::Dispatch(realm, node, c"error"));
                }
                GraphOutcome::Ready(mod_id) | GraphOutcome::CompileError(mod_id) => {
                    if external {
                        run.push(Operation::Dispatch(realm, node, c"load"));
                    }
                    run.push(Operation::EvaluateModule(realm, node, mod_id));
                }
                GraphOutcome::ResolveError(msg) => {
                    if external {
                        run.push(Operation::Dispatch(realm, node, c"load"));
                    }
                    run.push(Operation::ModuleError(realm, node, msg, String::new(), 1));
                }
            },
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
        let (
            script_type,
            src,
            text,
            async_flag,
            defer_flag,
            has_async_attr,
            has_nomodule,
            crossorigin,
            integrity,
            base_uri,
            doc_url,
            allow_scripts,
        ) = {
            let service = &self.dom;
            let tree = &service.tree;
            let Some(doc) = service.loading.documents.get(&realm) else {
                return;
            };
            if !tree.connected(node) || tree.document(node) != doc.node || tree.script_started(node)
            {
                return;
            }
            let raw_type = tree[node].attr("type").unwrap_or("");
            let script_type = if raw_type.eq_ignore_ascii_case("module") {
                ScriptType::Module
            } else if raw_type.eq_ignore_ascii_case("importmap") {
                ScriptType::ImportMap
            } else {
                let kind = raw_type
                    .split(';')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase();
                if matches!(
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
                    ScriptType::Classic
                } else {
                    return;
                }
            };
            let src = tree[node].attr("src").map(str::to_owned);
            let text = if src.is_none() {
                tree.script_text(node)
            } else {
                String::new()
            };
            (
                script_type,
                src,
                text,
                tree.script_async(node),
                tree[node].attr("defer").is_some(),
                tree[node].attr("async").is_some(),
                tree[node].attr("nomodule").is_some(),
                tree[node].attr("crossorigin").map(str::to_owned),
                tree[node].attr("integrity").unwrap_or_default().to_owned(),
                tree.base_uri(node),
                tree.document_url(doc.node).unwrap_or_default().to_owned(),
                doc.allow_scripts,
            )
        };
        match script_type {
            ScriptType::ImportMap => {
                self.dom.tree.mark_script_started(node);
                if !allow_scripts {
                    return;
                }
                if src.is_some() {
                    run.push(Operation::Dispatch(realm, node, c"error"));
                    return;
                }
                if let Err(err) = self.modules.parse_import_map(realm, &text, &base_uri) {
                    let (msg, kind) = match err {
                        ImportMapError::Syntax(msg) => (msg, 2),
                        ImportMapError::Type(msg) => (msg, 1),
                    };
                    run.push(Operation::ModuleError(realm, node, msg, doc_url, kind));
                }
            }
            ScriptType::Classic => {
                if src.is_none() && text.is_empty() {
                    return;
                }
                runtime_log!(reporter, 1, "script.prepared", {"realm":realm,"node":format!("{node:?}"),"ticket":id,"external":src.is_some(),"parser":parser,"async":async_flag,"defer":defer_flag,"allowed":allow_scripts});
                self.dom.tree.mark_script_started(node);
                if has_nomodule || !allow_scripts {
                    return;
                }
                let service = &mut self.dom;
                let Some(doc) = service.loading.documents.get_mut(&realm) else {
                    return;
                };
                let Some(src) = src else {
                    if parser && doc.stylesheets.blocking() {
                        doc.scripts.blocking = Some(id);
                        doc.scripts.pending.insert(id, (node, false));
                        doc.scripts.complete(id, Some((doc_url, text)));
                        run.push(Operation::Retain(realm, node, id));
                    } else {
                        run.push(Operation::Script(realm, node, doc_url, text, false));
                    }
                    return;
                };
                let scripts = &mut doc.scripts;
                if !async_flag {
                    if !parser {
                        scripts.ordered.push_back(id);
                    } else if defer_flag {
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
                let Ok(url) = resolve(&src, Some(&base_uri)) else {
                    scripts.complete(id, None);
                    return;
                };
                match url.scheme() {
                    "data" => {
                        let source = pyv8c_web::network::http::decode_data_url(url.as_str())
                            .filter(|body| integrity::matches(&integrity, body))
                            .map(|bytes| {
                                let body =
                                    bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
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
                            content
                                .filter(|blob| integrity::matches(&integrity, blob.bytes()))
                                .map(|blob| {
                                    (
                                        url.into(),
                                        String::from_utf8_lossy(blob.bytes()).into_owned(),
                                    )
                                }),
                        );
                    }
                    "http" | "https" => {
                        let command = crate::bridge::resources::Command::document(
                            id,
                            crate::resource_abi::SCRIPT,
                            url.into(),
                            doc.referrer.clone(),
                        );
                        service
                            .loading
                            .requests
                            .insert(id, (realm, Destination::Script(integrity)));
                        service.loading.outgoing.push(command);
                    }
                    _ => scripts.complete(id, None),
                }
            }
            ScriptType::Module => {
                if src.is_none() && text.is_empty() {
                    return;
                }
                runtime_log!(reporter, 1, "script.prepared", {"realm":realm,"node":format!("{node:?}"),"ticket":id,"external":src.is_some(),"parser":parser,"async":async_flag,"defer":defer_flag,"module":true,"allowed":allow_scripts});
                self.dom.tree.mark_script_started(node);
                if !allow_scripts {
                    return;
                }
                let credentials = if crossorigin
                    .as_deref()
                    .is_some_and(|v| v.eq_ignore_ascii_case("use-credentials"))
                {
                    modules::Credentials::Include
                } else {
                    modules::Credentials::SameOrigin
                };
                let external = src.is_some();
                {
                    let Some(doc) = self.dom.loading.documents.get_mut(&realm) else {
                        return;
                    };
                    if parser && !has_async_attr {
                        doc.scripts.deferred.push_back(id);
                    } else if !parser && external && !async_flag {
                        doc.scripts.ordered.push_back(id);
                    }
                    doc.scripts.pending.insert(id, (node, external));
                }
                run.push(Operation::Retain(realm, node, id));
                let Some(src) = src else {
                    self.start_inline_module_script(realm, id, base_uri, text, credentials);
                    return;
                };
                if src.trim().is_empty() {
                    if let Some(doc) = self.dom.loading.documents.get_mut(&realm) {
                        doc.scripts.complete_module(
                            id,
                            GraphOutcome::FetchFailed("Empty script src".into()),
                        );
                    }
                    return;
                }
                let Ok(url) = resolve(&src, Some(&base_uri)) else {
                    if let Some(doc) = self.dom.loading.documents.get_mut(&realm) {
                        doc.scripts.complete_module(
                            id,
                            GraphOutcome::FetchFailed("Invalid script URL".into()),
                        );
                    }
                    return;
                };
                self.start_external_module_script(realm, id, url, credentials, integrity);
            }
        }
    }
}
