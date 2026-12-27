//! Per-Realm ES module map, import maps, dependency graph, and dynamic import tickets.
//! C++ holds only V8 handles; all resolution, caching, MIME checks, and lifecycle live here.
use super::{Realm, Ticket};
use crate::{bridge::resources::Command, resource_abi as abi, runtime::session::Session};
use pyv8c_web::{
    network::http::{is_javascript_mime, is_json_mime, parse_data_url, resolve},
    runtime::import_map::{ImportMap, ImportMapError, Url},
};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    panic::{AssertUnwindSafe, catch_unwind},
    slice,
};

#[repr(C)]
pub(crate) struct ModuleAttr {
    pub key: *const u8,
    pub key_len: usize,
    pub value: *const u8,
    pub value_len: usize,
}

#[repr(C)]
pub(crate) struct ModuleRequestInput {
    pub specifier: *const u8,
    pub specifier_len: usize,
    pub attrs: *const ModuleAttr,
    pub attrs_len: usize,
    pub phase: u32,
    pub reserved: u32,
}

const _: () = assert!(size_of::<ModuleAttr>() == 32 && size_of::<ModuleRequestInput>() == 40);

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
    Fetching { ticket: Ticket },
    Fetched { source: String },
    Compiling,
    Compiled { deps: Vec<u64> },
    FetchFailed(String),
    ResolveError(String),
    CompileError,
}

#[derive(Clone, Debug)]
struct ModuleRecord {
    kind: ModuleType,
    credentials: &'static str,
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

struct ScriptModuleRoot {
    ticket: Ticket,
    root_module: u64,
    settled: bool,
}

struct DynamicImport {
    ticket: Ticket,
    root_module: u64,
}

#[derive(Default)]
struct RealmModules {
    import_map: ImportMap,
    map: HashMap<ModuleKey, u64>,
    records: HashMap<u64, ModuleRecord>,
    compile_queue: VecDeque<u64>,
    script_roots: HashMap<Ticket, ScriptModuleRoot>,
    dynamic_imports: Vec<DynamicImport>,
}

#[derive(Default)]
pub(crate) struct Modules {
    realms: HashMap<Realm, RealmModules>,
    in_flight: HashMap<Ticket, (Realm, u64)>,
    reply_buf: String,
}

unsafe fn read_utf8<'a>(ptr: *const u8, len: usize) -> Option<&'a str> {
    if len == 0 {
        return Some("");
    }
    if ptr.is_null() || len > isize::MAX as usize {
        return None;
    }
    std::str::from_utf8(unsafe { slice::from_raw_parts(ptr, len) }).ok()
}

unsafe fn parse_import_attributes(
    attrs: *const ModuleAttr,
    len: usize,
) -> Result<ModuleType, String> {
    if len == 0 {
        return Ok(ModuleType::JavaScript);
    }
    if attrs.is_null() || len > isize::MAX as usize / size_of::<ModuleAttr>() {
        return Err("Invalid import attributes".into());
    }
    let slice = unsafe { slice::from_raw_parts(attrs, len) };
    if slice.len() > 1 {
        return Err("Unsupported import attributes".into());
    }
    let attr = &slice[0];
    let key = unsafe { read_utf8(attr.key, attr.key_len) }
        .ok_or_else(|| "Invalid import attribute key".to_owned())?;
    let value = unsafe { read_utf8(attr.value, attr.value_len) }
        .ok_or_else(|| "Invalid import attribute value".to_owned())?;
    if key == "type" && value == "json" {
        Ok(ModuleType::Json)
    } else {
        Err(format!(
            "Failed to load module: unsupported import attribute \"{key}: {value}\"."
        ))
    }
}

fn mime_matches(kind: ModuleType, content_type: &str) -> bool {
    match kind {
        ModuleType::JavaScript => is_javascript_mime(content_type),
        ModuleType::Json => is_json_mime(content_type),
    }
}

fn decode_source(bytes: &[u8]) -> String {
    let body = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    String::from_utf8_lossy(body).into_owned()
}

fn graph_status(records: &HashMap<u64, ModuleRecord>, root_id: u64) -> GraphOutcome {
    fn visit(
        records: &HashMap<u64, ModuleRecord>,
        id: u64,
        visited: &mut HashSet<u64>,
        has_pending: &mut bool,
        first_error: &mut Option<GraphOutcome>,
    ) -> Option<GraphOutcome> {
        if !visited.insert(id) {
            return None;
        }
        let Some(record) = records.get(&id) else {
            return Some(GraphOutcome::FetchFailed("Missing module record".into()));
        };
        match &record.status {
            ModuleStatus::FetchFailed(msg) => Some(GraphOutcome::FetchFailed(msg.clone())),
            ModuleStatus::Fetching { .. }
            | ModuleStatus::Fetched { .. }
            | ModuleStatus::Compiling => {
                *has_pending = true;
                None
            }
            ModuleStatus::CompileError => {
                if first_error.is_none() {
                    *first_error = Some(GraphOutcome::CompileError(id));
                }
                None
            }
            ModuleStatus::ResolveError(msg) => {
                if first_error.is_none() {
                    *first_error = Some(GraphOutcome::ResolveError(msg.clone()));
                }
                None
            }
            ModuleStatus::Compiled { deps } => {
                for &dep in deps {
                    if let Some(fail) = visit(records, dep, visited, has_pending, first_error) {
                        return Some(fail);
                    }
                }
                None
            }
        }
    }
    let mut visited = HashSet::new();
    let mut has_pending = false;
    let mut first_error = None;
    if let Some(fail) = visit(
        records,
        root_id,
        &mut visited,
        &mut has_pending,
        &mut first_error,
    ) {
        return fail;
    }
    if has_pending {
        GraphOutcome::Pending
    } else if let Some(err) = first_error {
        err
    } else {
        GraphOutcome::Ready(root_id)
    }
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
        if state.compile_queue.iter().any(|id| {
            matches!(
                state.records.get(id).map(|r| &r.status),
                Some(ModuleStatus::Fetched { .. })
            )
        }) {
            return true;
        }
        state.dynamic_imports.iter().any(|imp| {
            !matches!(
                graph_status(&state.records, imp.root_module),
                GraphOutcome::Pending
            )
        })
    }

    pub(crate) fn next_compile(
        &mut self,
        realm: Realm,
    ) -> Option<(u64, ModuleType, String, String)> {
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
                return Some((id, kind, url, source));
            }
        }
        None
    }

    pub(crate) fn next_dynamic_import(&mut self, realm: Realm) -> Option<(Ticket, GraphOutcome)> {
        let state = self.realms.get_mut(&realm)?;
        let pos = state.dynamic_imports.iter().position(|imp| {
            !matches!(
                graph_status(&state.records, imp.root_module),
                GraphOutcome::Pending
            )
        })?;
        let imp = state.dynamic_imports.remove(pos);
        let outcome = graph_status(&state.records, imp.root_module);
        Some((imp.ticket, outcome))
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
                    ModuleStatus::Fetching { ticket } => {
                        keep_tickets.insert(*ticket);
                    }
                    ModuleStatus::Compiled { deps } => {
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
            .collect()
    }

    fn base_url(&self, _realm: Realm, fallback: &str) -> Result<Url, String> {
        Url::parse(fallback).map_err(|_| "Invalid module base URL.".into())
    }
}

impl Session {
    fn module_fetch_origin(&self, realm: Realm) -> String {
        self.dom
            .loading
            .origin(realm)
            .or_else(|| self.messages.worker().map(|w| w.origin.as_str()))
            .unwrap_or("null")
            .to_owned()
    }

    pub(crate) fn start_inline_module_script(
        &mut self,
        realm: Realm,
        script_ticket: Ticket,
        base_url: String,
        source: String,
        credentials: &'static str,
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
        state.script_roots.insert(
            script_ticket,
            ScriptModuleRoot {
                ticket: script_ticket,
                root_module: mod_id,
                settled: false,
            },
        );
        self.sync_module_scripts(realm);
    }

    pub(crate) fn start_external_module_script(
        &mut self,
        realm: Realm,
        script_ticket: Ticket,
        url: Url,
        credentials: &'static str,
    ) {
        let mod_id = self.ensure_module(realm, url, ModuleType::JavaScript, credentials);
        let state = self.modules.realms.entry(realm).or_default();
        state.script_roots.insert(
            script_ticket,
            ScriptModuleRoot {
                ticket: script_ticket,
                root_module: mod_id,
                settled: false,
            },
        );
        self.sync_module_scripts(realm);
    }

    pub(crate) fn ensure_module(
        &mut self,
        realm: Realm,
        url: Url,
        kind: ModuleType,
        credentials: &'static str,
    ) -> u64 {
        let key = ModuleKey {
            url: url.as_str().to_owned(),
            kind,
        };
        if let Some(&existing) = self
            .modules
            .realms
            .get(&realm)
            .and_then(|s| s.map.get(&key))
        {
            return existing;
        }
        let mod_id = self.allocate_id();
        let url_str: String = url.clone().into();
        let (status, enqueue_compile) = match url.scheme() {
            "data" => match parse_data_url(url.as_str()) {
                Some((mime, bytes)) if mime_matches(kind, &mime) => (
                    ModuleStatus::Fetched {
                        source: decode_source(&bytes),
                    },
                    true,
                ),
                Some(_) => (
                    ModuleStatus::FetchFailed(
                        "Failed to load module script: unsupported MIME type.".into(),
                    ),
                    false,
                ),
                None => (
                    ModuleStatus::FetchFailed("Failed to decode module data URL.".into()),
                    false,
                ),
            },
            "blob" => match self
                .timelines
                .get(&realm)
                .and_then(|t| t.object_urls.acquire(url.as_str()))
            {
                Some(blob) if mime_matches(kind, blob.mime()) => (
                    ModuleStatus::Fetched {
                        source: decode_source(blob.bytes()),
                    },
                    true,
                ),
                Some(_) => (
                    ModuleStatus::FetchFailed(
                        "Failed to load module script: unsupported MIME type.".into(),
                    ),
                    false,
                ),
                None => (
                    ModuleStatus::FetchFailed("Failed to fetch module script.".into()),
                    false,
                ),
            },
            "http" | "https" => {
                let fetch_ticket = self.allocate_id();
                let origin = self.module_fetch_origin(realm);
                let command = Command {
                    ticket: fetch_ticket,
                    kind: abi::FETCH,
                    url: url_str.clone(),
                    method: "GET".into(),
                    origin,
                    credentials: credentials.into(),
                    mode: "cors".into(),
                    redirect: "follow".into(),
                    ..Default::default()
                };
                self.dom.loading.outgoing.push(command);
                self.modules.in_flight.insert(fetch_ticket, (realm, mod_id));
                (
                    ModuleStatus::Fetching {
                        ticket: fetch_ticket,
                    },
                    false,
                )
            }
            _ => (
                ModuleStatus::FetchFailed("Unsupported module URL scheme.".into()),
                false,
            ),
        };
        let state = self.modules.realms.entry(realm).or_default();
        state.map.insert(key, mod_id);
        state.records.insert(
            mod_id,
            ModuleRecord {
                kind,
                credentials,
                response_url: url_str,
                status,
            },
        );
        if enqueue_compile {
            state.compile_queue.push_back(mod_id);
        }
        mod_id
    }

    pub(crate) fn complete_module_fetch(
        &mut self,
        ticket: Ticket,
        response: &abi::Response,
    ) -> bool {
        let Some((realm, mod_id)) = self.modules.in_flight.remove(&ticket) else {
            return false;
        };
        let Some(state) = self.modules.realms.get_mut(&realm) else {
            return true;
        };
        let Some(record) = state.records.get_mut(&mod_id) else {
            return true;
        };
        if response.kind == abi::SUCCESS && (200..300).contains(&response.status) {
            let response_url = unsafe { response.url.text() }.map(str::to_owned);
            let response_type = unsafe { response.response_type.text() }.unwrap_or_default();
            let headers_ok = response.headers_len <= isize::MAX as usize / size_of::<abi::Header>()
                && (response.headers_len == 0 || !response.headers.is_null());
            let content_type = if headers_ok && response.headers_len != 0 {
                let headers =
                    unsafe { slice::from_raw_parts(response.headers, response.headers_len) };
                headers.iter().find_map(|h| {
                    let name = unsafe { h.name.text()? };
                    if name.eq_ignore_ascii_case("content-type") {
                        unsafe { h.value.read() }.and_then(|bytes| std::str::from_utf8(bytes).ok())
                    } else {
                        None
                    }
                })
            } else {
                None
            };
            if let Some(url) = response_url
                && !matches!(response_type, "opaque" | "opaqueredirect")
                && content_type.is_some_and(|ct| mime_matches(record.kind, ct))
            {
                record.response_url = url;
                record.status = ModuleStatus::Fetched {
                    source: decode_source(response.body.as_ref()),
                };
                state.compile_queue.push_back(mod_id);
            } else {
                record.status = ModuleStatus::FetchFailed(
                    "Failed to load module script: invalid MIME type.".into(),
                );
            }
        } else {
            record.status = ModuleStatus::FetchFailed("Failed to fetch module script.".into());
        }
        self.sync_module_scripts(realm);
        true
    }

    pub(crate) fn sync_module_scripts(&mut self, realm: Realm) {
        let Some(state) = self.modules.realms.get_mut(&realm) else {
            return;
        };
        let mut ready = Vec::new();
        for root in state.script_roots.values_mut() {
            if root.settled {
                continue;
            }
            let outcome = graph_status(&state.records, root.root_module);
            if !matches!(outcome, GraphOutcome::Pending) {
                root.settled = true;
                ready.push((root.ticket, outcome));
            }
        }
        if ready.is_empty() {
            return;
        }
        if let Some(doc) = self.dom.loading.documents.get_mut(&realm) {
            for (ticket, outcome) in ready {
                doc.scripts.complete_module(ticket, outcome);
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

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_module_compiled(
    session: &mut Session,
    realm: Realm,
    module_id: u64,
    ok: bool,
    requests: *const ModuleRequestInput,
    count: usize,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        if !ok {
            if let Some(state) = session.modules.realms.get_mut(&realm)
                && let Some(record) = state.records.get_mut(&module_id)
            {
                record.status = ModuleStatus::CompileError;
            }
            session.sync_module_scripts(realm);
            return true;
        }
        if count > isize::MAX as usize / size_of::<ModuleRequestInput>()
            || (count != 0 && requests.is_null())
        {
            return false;
        }
        let reqs = if count == 0 {
            &[][..]
        } else {
            unsafe { slice::from_raw_parts(requests, count) }
        };
        let (base_url, credentials) = {
            let Some(record) = session
                .modules
                .realms
                .get(&realm)
                .and_then(|s| s.records.get(&module_id))
            else {
                return false;
            };
            (record.response_url.clone(), record.credentials)
        };
        let Ok(base) = Url::parse(&base_url) else {
            if let Some(record) = session
                .modules
                .realms
                .get_mut(&realm)
                .and_then(|s| s.records.get_mut(&module_id))
            {
                record.status = ModuleStatus::ResolveError("Invalid module base URL.".into());
            }
            session.sync_module_scripts(realm);
            return true;
        };

        // Validate and resolve all requests before dispatching fetches for any dependency.
        let mut resolved = Vec::with_capacity(reqs.len());
        let mut resolve_error = None;
        {
            let state = session.modules.realms.entry(realm).or_default();
            for req in reqs {
                if req.phase != 0 {
                    resolve_error = Some("Unsupported module import phase.".to_owned());
                    break;
                }
                let Some(spec) = (unsafe { read_utf8(req.specifier, req.specifier_len) }) else {
                    resolve_error = Some("Invalid module specifier.".to_owned());
                    break;
                };
                let kind = match unsafe { parse_import_attributes(req.attrs, req.attrs_len) } {
                    Ok(k) => k,
                    Err(msg) => {
                        resolve_error = Some(msg);
                        break;
                    }
                };
                match state.import_map.resolve(spec, &base, true) {
                    Ok(url) => resolved.push((url, kind)),
                    Err(msg) => {
                        resolve_error = Some(msg);
                        break;
                    }
                }
            }
        }
        if let Some(msg) = resolve_error {
            if let Some(record) = session
                .modules
                .realms
                .get_mut(&realm)
                .and_then(|s| s.records.get_mut(&module_id))
            {
                record.status = ModuleStatus::ResolveError(msg);
            }
            session.sync_module_scripts(realm);
            return true;
        }
        let mut deps = Vec::with_capacity(resolved.len());
        for (url, kind) in resolved {
            deps.push(session.ensure_module(realm, url, kind, credentials));
        }
        if let Some(record) = session
            .modules
            .realms
            .get_mut(&realm)
            .and_then(|s| s.records.get_mut(&module_id))
        {
            record.status = ModuleStatus::Compiled { deps };
        }
        session.sync_module_scripts(realm);
        true
    }))
    .unwrap_or(false)
}

#[unsafe(no_mangle)]
extern "C" fn bindings_module_dep(
    session: &Session,
    realm: Realm,
    module_id: u64,
    index: usize,
) -> u64 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(record) = session
            .modules
            .realms
            .get(&realm)
            .and_then(|s| s.records.get(&module_id))
        else {
            return 0;
        };
        match &record.status {
            ModuleStatus::Compiled { deps } => deps.get(index).copied().unwrap_or(0),
            _ => 0,
        }
    }))
    .unwrap_or(0)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_module_meta_url(
    session: &Session,
    realm: Realm,
    module_id: u64,
    url: *mut *const u8,
    len: *mut usize,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        if url.is_null() || len.is_null() {
            return false;
        }
        let Some(record) = session
            .modules
            .realms
            .get(&realm)
            .and_then(|s| s.records.get(&module_id))
        else {
            return false;
        };
        unsafe {
            *url = record.response_url.as_ptr();
            *len = record.response_url.len();
        }
        true
    }))
    .unwrap_or(false)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_module_resolve(
    session: &mut Session,
    realm: Realm,
    base: *const u8,
    base_len: usize,
    specifier: *const u8,
    spec_len: usize,
    out: *mut *const u8,
    out_len: *mut usize,
    is_error: *mut bool,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        if out.is_null() || out_len.is_null() || is_error.is_null() {
            return false;
        }
        let Some(base_str) = (unsafe { read_utf8(base, base_len) }) else {
            return false;
        };
        let Some(spec_str) = (unsafe { read_utf8(specifier, spec_len) }) else {
            return false;
        };
        let base_url = match session.modules.base_url(realm, base_str) {
            Ok(u) => u,
            Err(msg) => {
                session.modules.reply_buf = msg;
                unsafe {
                    *out = session.modules.reply_buf.as_ptr();
                    *out_len = session.modules.reply_buf.len();
                    *is_error = true;
                }
                return true;
            }
        };
        let state = session.modules.realms.entry(realm).or_default();
        match state.import_map.resolve(spec_str, &base_url, false) {
            Ok(url) => {
                session.modules.reply_buf = url.into();
                unsafe { *is_error = false };
            }
            Err(msg) => {
                session.modules.reply_buf = msg;
                unsafe { *is_error = true };
            }
        }
        unsafe {
            *out = session.modules.reply_buf.as_ptr();
            *out_len = session.modules.reply_buf.len();
        }
        true
    }))
    .unwrap_or(false)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_dynamic_import(
    session: &mut Session,
    realm: Realm,
    referrer: *const u8,
    referrer_len: usize,
    specifier: *const u8,
    spec_len: usize,
    attrs: *const ModuleAttr,
    attrs_len: usize,
    ticket_out: *mut u64,
    error_out: *mut *const u8,
    error_len: *mut usize,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        if ticket_out.is_null() || error_out.is_null() || error_len.is_null() {
            return false;
        }
        let set_err = |session: &mut Session, msg: String| {
            session.modules.reply_buf = msg;
            unsafe {
                *error_out = session.modules.reply_buf.as_ptr();
                *error_len = session.modules.reply_buf.len();
            }
            false
        };
        let Some(ref_str) = (unsafe { read_utf8(referrer, referrer_len) }) else {
            return set_err(session, "Invalid referrer URL.".into());
        };
        let Some(spec_str) = (unsafe { read_utf8(specifier, spec_len) }) else {
            return set_err(session, "Invalid module specifier.".into());
        };
        let kind = match unsafe { parse_import_attributes(attrs, attrs_len) } {
            Ok(k) => k,
            Err(msg) => return set_err(session, msg),
        };
        let fallback = if ref_str.is_empty() {
            session.module_fallback_base(realm)
        } else {
            Some(ref_str.to_owned())
        };
        let base_url = match fallback.as_deref().and_then(|s| resolve(s, None).ok()) {
            Some(u) => u,
            None => return set_err(session, "Failed to resolve module base URL.".into()),
        };
        let target_url = match session
            .modules
            .realms
            .entry(realm)
            .or_default()
            .import_map
            .resolve(spec_str, &base_url, true)
        {
            Ok(url) => url,
            Err(msg) => return set_err(session, msg),
        };
        let mod_id = session.ensure_module(realm, target_url, kind, "same-origin");
        let ticket = session.allocate_id();
        session
            .modules
            .realms
            .entry(realm)
            .or_default()
            .dynamic_imports
            .push(DynamicImport {
                ticket,
                root_module: mod_id,
            });
        unsafe { *ticket_out = ticket };
        true
    }))
    .unwrap_or(false)
}
