//! Per-Realm ES module map, import maps, dependency graph, and dynamic import tickets.
//! C++ holds only V8 handles; all resolution, caching, MIME checks, and lifecycle live here.
mod bridge;
mod fetch;
mod graph;
use super::{Realm, Ticket};
use crate::{bridge::resources::Command, runtime::session::Session};
use pyv8c_web::runtime::import_map::{ImportMap, ImportMapError, Url};
use std::collections::{HashMap, HashSet, VecDeque};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub(crate) enum ModuleType {
    JavaScript = 0,
    Json = 1,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ModuleKey {
    url: String,
    kind: ModuleType,
}

#[derive(Clone, Debug)]
enum ModuleStatus {
    Fetching { ticket: Ticket, integrity: String },
    Fetched { source: String },
    Compiling,
    Compiled { deps: Vec<u64>, ready: bool },
    FetchFailed(String),
    ResolveError(String),
    CompileError,
}

#[derive(Clone, Debug)]
struct ModuleRecord {
    kind: ModuleType,
    credentials: Credentials,
    response_url: String,
    status: ModuleStatus,
}

#[derive(Clone, Debug)]
pub(crate) enum GraphOutcome {
    Pending,
    Ready(u64),
    FetchFailed(String),
    ResolveError(String),
    CompileError(u64),
}

// The engine stores this opaque value alongside the final URL. Per-script
// identities would make identical sources miss V8's compilation cache.
#[repr(u32)]
#[derive(Clone, Copy, Debug)]
pub(crate) enum Credentials {
    SameOrigin = 0,
    Include = 1,
    Omit = 2,
}

struct PendingRoot {
    ticket: Ticket,
    root_module: u64,
}

#[derive(Default)]
struct RealmModules {
    import_map: ImportMap,
    map: HashMap<ModuleKey, u64>,
    records: HashMap<u64, ModuleRecord>,
    compile_queue: VecDeque<u64>,
    script_roots: Vec<PendingRoot>,
    ready_imports: VecDeque<(Ticket, GraphOutcome)>,
    dynamic_imports: Vec<PendingRoot>,
    worker_entry: Option<u64>,
    worker_entry_ready: Option<GraphOutcome>,
}

#[derive(Default)]
pub(crate) struct Modules {
    realms: HashMap<Realm, RealmModules>,
    in_flight: HashMap<Ticket, (Realm, u64)>,
    reply_buf: String,
}

fn cancel_outgoing_ticket(outgoing: &mut Vec<Command>, ticket: Ticket) {
    if let Some(index) = outgoing.iter().position(|cmd| cmd.ticket == ticket) {
        outgoing.remove(index);
    } else {
        outgoing.push(Command::cancel(ticket));
    }
}

impl Modules {
    pub(crate) fn runnable(&self, realm: Realm) -> bool {
        let Some(state) = self.realms.get(&realm) else {
            return false;
        };
        !state.compile_queue.is_empty()
            || !state.ready_imports.is_empty()
            || state.worker_entry_ready.is_some()
    }

    pub(crate) fn take_worker_entry_ready(&mut self, realm: Realm) -> Option<GraphOutcome> {
        self.realms.get_mut(&realm)?.worker_entry_ready.take()
    }

    pub(super) fn next_compile(
        &mut self,
        realm: Realm,
    ) -> Option<(u64, ModuleType, Credentials, String, String)> {
        let state = self.realms.get_mut(&realm)?;
        while let Some(id) = state.compile_queue.pop_front() {
            let Some(record) = state.records.get_mut(&id) else {
                continue;
            };
            if let ModuleStatus::Fetched { source } = &mut record.status {
                let source = std::mem::take(source);
                let kind = record.kind;
                let url = record.response_url.clone();
                record.status = ModuleStatus::Compiling;
                return Some((id, kind, record.credentials, url, source));
            }
        }
        None
    }

    pub(crate) fn next_dynamic_import(&mut self, realm: Realm) -> Option<(Ticket, GraphOutcome)> {
        let state = self.realms.get_mut(&realm)?;
        state.ready_imports.pop_front()
    }

    pub(crate) fn parse_import_map(
        &mut self,
        realm: Realm,
        text: &str,
        base_url: &str,
    ) -> Result<(), ImportMapError> {
        let base = Url::parse(base_url)
            .map_err(|_| ImportMapError::Type("Invalid base URL for import map.".into()))?;
        self.realms
            .entry(realm)
            .or_default()
            .import_map
            .parse_and_merge(text, &base)
    }

    pub(crate) fn retire(&mut self, realm: Realm, outgoing: &mut Vec<Command>) {
        let tickets: Vec<Ticket> = self
            .in_flight
            .iter()
            .filter_map(|(&ticket, &(owner, _))| (owner == realm).then_some(ticket))
            .collect();
        for ticket in tickets {
            self.in_flight.remove(&ticket);
            cancel_outgoing_ticket(outgoing, ticket);
        }
        self.realms.remove(&realm);
    }

    pub(crate) fn cancel_script_loads(&mut self, realm: Realm, outgoing: &mut Vec<Command>) {
        let Some(state) = self.realms.get_mut(&realm) else {
            return;
        };
        state.script_roots.clear();
        let mut keep_tickets = HashSet::new();
        let mut stack: Vec<u64> = state
            .dynamic_imports
            .iter()
            .map(|i| i.root_module)
            .collect();
        let mut visited = HashSet::new();
        while let Some(id) = stack.pop() {
            if !visited.insert(id) {
                continue;
            }
            if let Some(record) = state.records.get(&id) {
                match &record.status {
                    ModuleStatus::Fetching { ticket, .. } => {
                        keep_tickets.insert(*ticket);
                    }
                    ModuleStatus::Compiled { deps, .. } => {
                        stack.extend(deps.iter().copied());
                    }
                    _ => {}
                }
            }
        }
        let cancel: Vec<Ticket> = self
            .in_flight
            .iter()
            .filter_map(|(&ticket, &(owner, _))| {
                (owner == realm && !keep_tickets.contains(&ticket)).then_some(ticket)
            })
            .collect();
        for ticket in cancel {
            if let Some((_, mod_id)) = self.in_flight.remove(&ticket) {
                if let Some(record) = state.records.get_mut(&mod_id)
                    && matches!(record.status, ModuleStatus::Fetching { .. })
                {
                    record.status = ModuleStatus::FetchFailed("Module load cancelled".into());
                }
                cancel_outgoing_ticket(outgoing, ticket);
            }
        }
    }

    pub(crate) fn cancel_dynamic_imports(&mut self, realm: Realm) -> Vec<Ticket> {
        let Some(state) = self.realms.get_mut(&realm) else {
            return Vec::new();
        };
        state
            .dynamic_imports
            .drain(..)
            .map(|imp| imp.ticket)
            .chain(state.ready_imports.drain(..).map(|(ticket, _)| ticket))
            .collect()
    }
}

impl Session {
    pub(super) fn start_inline_module_script(
        &mut self,
        realm: Realm,
        script_ticket: Ticket,
        base_url: String,
        source: String,
        credentials: Credentials,
    ) {
        let mod_id = self.allocate_id();
        let state = self.modules.realms.entry(realm).or_default();
        state.records.insert(
            mod_id,
            ModuleRecord {
                kind: ModuleType::JavaScript,
                credentials,
                response_url: base_url,
                status: ModuleStatus::Fetched { source },
            },
        );
        state.compile_queue.push_back(mod_id);
        state.script_roots.push(PendingRoot {
            ticket: script_ticket,
            root_module: mod_id,
        });
        self.advance_module_graphs(realm);
    }

    pub(super) fn start_external_module_script(
        &mut self,
        realm: Realm,
        script_ticket: Ticket,
        url: Url,
        credentials: Credentials,
        integrity: String,
    ) {
        let mod_id = self.ensure_module(realm, url, ModuleType::JavaScript, credentials, integrity);
        let state = self.modules.realms.entry(realm).or_default();
        state.script_roots.push(PendingRoot {
            ticket: script_ticket,
            root_module: mod_id,
        });
        self.advance_module_graphs(realm);
    }

    pub(crate) fn advance_module_graphs(&mut self, realm: Realm) {
        let Some(state) = self.modules.realms.get_mut(&realm) else {
            return;
        };
        if let Some(doc) = self.dom.loading.documents.get_mut(&realm) {
            state.script_roots.retain(|root| {
                let outcome = graph::status(&mut state.records, root.root_module);
                if matches!(outcome, GraphOutcome::Pending) {
                    return true;
                }
                doc.scripts.complete_module(root.ticket, outcome);
                false
            });
        }
        state.dynamic_imports.retain(|root| {
            let outcome = graph::status(&mut state.records, root.root_module);
            if matches!(outcome, GraphOutcome::Pending) {
                return true;
            }
            state.ready_imports.push_back((root.ticket, outcome));
            false
        });
        if let Some(root) = state.worker_entry {
            let outcome = graph::status(&mut state.records, root);
            if !matches!(outcome, GraphOutcome::Pending) {
                state.worker_entry = None;
                state.worker_entry_ready = Some(outcome);
            }
        }
    }

    pub(crate) fn start_worker_module(&mut self, realm: Realm) {
        let Some(info) = self.messages.worker() else {
            return;
        };
        if !info.is_module {
            return;
        }
        if self
            .modules
            .realms
            .get(&realm)
            .is_some_and(|s| s.worker_entry.is_some() || s.worker_entry_ready.is_some())
        {
            return;
        }
        let (url_str, credentials) = (info.url.clone(), info.credentials);
        let entry = self.messages.take_worker_entry();
        self.messages.set_hold_incoming(true);
        match entry {
            crate::api::messaging::WorkerEntry::ModuleFetch => {
                if let Ok(url) = Url::parse(&url_str) {
                    let mod_id = self.ensure_module(
                        realm,
                        url,
                        ModuleType::JavaScript,
                        credentials,
                        String::new(),
                    );
                    self.modules.realms.entry(realm).or_default().worker_entry = Some(mod_id);
                    self.advance_module_graphs(realm);
                } else {
                    self.modules
                        .realms
                        .entry(realm)
                        .or_default()
                        .worker_entry_ready = Some(GraphOutcome::FetchFailed(
                        "Invalid worker module URL.".into(),
                    ));
                }
            }
            crate::api::messaging::WorkerEntry::ModuleInline { bytes, mime } => {
                let mod_id = self.allocate_id();
                let status = fetch::fetched(ModuleType::JavaScript, &mime, "", &bytes);
                let enqueue = matches!(status, ModuleStatus::Fetched { .. });
                let state = self.modules.realms.entry(realm).or_default();
                state.map.insert(
                    ModuleKey {
                        url: url_str.clone(),
                        kind: ModuleType::JavaScript,
                    },
                    mod_id,
                );
                state.records.insert(
                    mod_id,
                    ModuleRecord {
                        kind: ModuleType::JavaScript,
                        credentials,
                        response_url: url_str,
                        status,
                    },
                );
                if enqueue {
                    state.compile_queue.push_back(mod_id);
                }
                state.worker_entry = Some(mod_id);
                self.advance_module_graphs(realm);
            }
            crate::api::messaging::WorkerEntry::ModuleInvalid
            | crate::api::messaging::WorkerEntry::Classic => {
                self.modules
                    .realms
                    .entry(realm)
                    .or_default()
                    .worker_entry_ready = Some(GraphOutcome::FetchFailed(
                    "Failed to load module worker script.".into(),
                ));
            }
        }
    }

    fn module_fallback_base(&self, realm: Realm) -> Option<String> {
        if let Some(doc_node) = self.dom.loading.document_node(realm) {
            Some(self.dom.tree.base_uri(doc_node))
        } else {
            self.messages.worker().map(|w| w.url.clone())
        }
    }
}
