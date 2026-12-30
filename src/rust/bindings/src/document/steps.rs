//! Each synchronous DOM invocation gets a separate continuation. Reentrancy
//! cannot consume actions belonging to a suspended parser or outer listener.
use super::{modules::GraphOutcome, *};
use crate::diagnostics::{Reporter, runtime_log};
use std::{
    ffi::CStr,
    panic::{AssertUnwindSafe, catch_unwind},
};

pub(super) enum Operation {
    Discover(ResourceChange, bool),
    Navigate(Realm, NodeId, bool),
    Create(Mount, Realm),
    Drop(Realm),
    Reject(Realm, Ticket, bool),
    Dispatch(Realm, NodeId, &'static CStr),
    Retain(Realm, NodeId, Ticket),
    Release(Realm, NodeId, Ticket),
    Script(Realm, NodeId, String, String, bool),
    EvaluateModule(Realm, NodeId, u64),
    ModuleError(Realm, NodeId, String, String, u32),
    Interactive(Realm),
    Pump(Realm),
    DomContentLoaded(Realm),
    Load(Realm),
    Finish(Realm),
    Effect(Realm, u64),
}
#[derive(Default)]
pub(super) struct Run {
    todo: Vec<Operation>,
    source: Option<(String, String)>,
}
impl Run {
    pub fn push(&mut self, op: Operation) {
        self.todo.push(op);
    }
}
#[repr(u32)]
#[derive(Default)]
enum Action {
    #[default]
    Done,
    Create,
    Drop,
    Script,
    Lifecycle,
    Dispatch,
    Links,
    Retain,
    Release,
    RejectTypeError,
    CompileModule,
    EvaluateModule,
    SettleImport,
    Effect,
}
#[repr(C)]
#[derive(Default)]
struct Step {
    kind: Action,
    realm: Realm,
    target: u64,
    data: *const u8,
    len: usize,
    url: *const u8,
    size: usize,
    result: Output,
}
const _: () = assert!(size_of::<Step>() == 112);
impl Step {
    fn new(kind: Action, realm: Realm) -> Self {
        Self {
            kind,
            realm,
            ..Default::default()
        }
    }
    fn event(realm: Realm, name: &CStr, flags: u64) -> Self {
        Self {
            data: name.as_ptr().cast(),
            target: flags,
            ..Self::new(Action::Lifecycle, realm)
        }
    }
}
impl Session {
    // Revoke transport ownership first. The original Realm still owns the
    // resolvers and error prototypes until the replacement is committed.
    fn cancel_frame_promises(&mut self, frame: Realm, run: &mut Run) {
        let mut requests = Vec::new();
        let realms: Vec<Realm> = self.timelines.keys().copied().collect();
        for realm in realms {
            let mut cursor = realm;
            while cursor != frame {
                let Some((parent, _)) = self
                    .dom
                    .loading
                    .documents
                    .get(&cursor)
                    .and_then(|doc| doc.parent)
                else {
                    break;
                };
                cursor = parent;
            }
            if cursor != frame {
                continue;
            }
            if let Some(timeline) = self.timelines.get_mut(&realm) {
                let pending: Vec<Ticket> = timeline.resources.pending_promises().collect();
                for ticket in pending {
                    timeline.resources.cancel(ticket);
                    requests.push((ticket, realm));
                }
            }
            for ticket in self.modules.cancel_dynamic_imports(realm) {
                requests.push((ticket, realm));
            }
        }
        requests.sort_unstable();
        // One checkpoint for the whole batch; never run callbacks between
        // cancellations or while a nested DOM call has JS on the stack.
        for (i, (ticket, realm)) in requests.into_iter().rev().enumerate() {
            run.push(Operation::Reject(realm, ticket, i == 0));
        }
    }

    fn pump(&mut self, realm: Realm, run: &mut Run) -> Option<Step> {
        if let Some((mod_id, kind, credentials, url, source)) = self.modules.next_compile(realm) {
            let step = Step {
                data: source.as_ptr(),
                len: source.len(),
                url: url.as_ptr(),
                size: url.len(),
                target: mod_id,
                result: Output {
                    brand: kind as u32,
                    handle: credentials as u64,
                    ..Default::default()
                },
                ..Step::new(Action::CompileModule, realm)
            };
            run.source = Some((url, source));
            return Some(step);
        }
        if let Some((ticket, outcome)) = self.modules.next_dynamic_import(realm) {
            let mut step = Step {
                size: ticket as usize,
                ..Step::new(Action::SettleImport, realm)
            };
            match outcome {
                GraphOutcome::Ready(mod_id) | GraphOutcome::CompileError(mod_id) => {
                    step.target = mod_id;
                }
                GraphOutcome::FetchFailed(msg) | GraphOutcome::ResolveError(msg) => {
                    step.data = msg.as_ptr();
                    step.len = msg.len();
                    step.result.brand = 1;
                    run.source = Some((String::new(), msg));
                }
                GraphOutcome::Pending => unreachable!(),
            }
            return Some(step);
        }
        if let Some(outcome) = self.modules.take_worker_entry_ready(realm) {
            match outcome {
                GraphOutcome::Ready(mod_id) => {
                    self.messages.set_hold_incoming(false);
                    let url = self
                        .messages
                        .worker()
                        .map(|w| w.url.clone())
                        .unwrap_or_default();
                    let step = Step {
                        target: mod_id,
                        url: url.as_ptr(),
                        size: url.len(),
                        ..Step::new(Action::EvaluateModule, realm)
                    };
                    run.source = Some((url, String::new()));
                    return Some(step);
                }
                GraphOutcome::FetchFailed(_)
                | GraphOutcome::ResolveError(_)
                | GraphOutcome::CompileError(_) => {
                    self.messages.fail_worker_startup();
                    return Some(Step::default());
                }
                GraphOutcome::Pending => unreachable!(),
            }
        }
        let reporter = Reporter::for_session(self);
        let dom = &mut self.dom;
        let waiting = dom.loading.waiting(realm);
        let doc = dom.loading.documents.get_mut(&realm)?;
        if let Some((frame, id, result, history_mode)) = doc.commits.pop_front() {
            if let Some(child) = dom
                .loading
                .frames
                .get_mut(&frame)
                .filter(|c| c.ticket == Some(id))
            {
                child.ticket = None;
                if let Some(snapshot) = result {
                    let old = child.active;
                    run.push(Operation::Create(
                        Mount {
                            parent: realm,
                            node: frame,
                            snapshot,
                            history_mode,
                        },
                        old,
                    ));
                    self.cancel_frame_promises(old, run);
                } else {
                    child.waiting = false;
                    run.push(Operation::Dispatch(realm, frame, c"load"));
                }
            }
            return None;
        }
        if doc.stylesheets.next(&mut dom.tree, doc.node, realm, run)
            || doc.scripts.next(
                realm,
                matches!(doc.phase, Phase::Deferred),
                !doc.stylesheets.blocking(),
                run,
            )
            || !doc.advanceable(waiting)
        {
            return None;
        }
        match &mut doc.phase {
            Phase::Parsing(parser) => {
                let next = dom.tree.parse_step(parser);
                let mut step = Step::new(Action::Links, realm);
                if let Some(node) = next {
                    let change = match dom.tree[node].name.as_str() {
                        "iframe" => ResourceChange::Frame(node),
                        "link" => ResourceChange::Link(node),
                        _ => ResourceChange::Script(node),
                    };
                    run.push(Operation::Pump(realm));
                    run.push(Operation::Discover(change, true));
                } else {
                    runtime_log!(reporter, 1, "document.parsed", {"realm":realm,"document":format!("{:?}",doc.node)});
                    doc.parsed();
                    run.push(Operation::Interactive(realm));
                }
                dom.graph.links.clear();
                self.finish_links(&mut step.result)?;
                step.result.reactions = self.custom_elements.has_reactions();
                (step.result.link_count != 0 || step.result.reactions).then_some(step)
            }
            Phase::Deferred => {
                runtime_log!(reporter, 1, "document.dom_content_loaded", {"realm":realm});
                doc.deferred();
                run.push(Operation::DomContentLoaded(realm));
                Some(Step::event(realm, c"DOMContentLoaded", 2))
            }
            Phase::Children => {
                dom.tree.ready(doc.node, 2)?;
                runtime_log!(reporter, 0, "document.ready_state", {"realm":realm,"state":"complete"});
                doc.completing();
                run.push(Operation::Load(realm));
                Some(Step::event(realm, c"readystatechange", 0))
            }
            Phase::Completing | Phase::Idle => None,
        }
    }
    fn target_step(&mut self, realm: Realm, node: NodeId, kind: Action) -> Option<Step> {
        self.dom.graph.links.clear();
        let mut result = self.expose(node)?;
        self.export_links(&mut result);
        Some(Step {
            target: result.handle,
            result,
            ..Step::new(kind, realm)
        })
    }
    fn advance(&mut self, run: &mut Run) -> Option<Step> {
        let reporter = Reporter::for_session(self);
        use Operation::*;
        while let Some(op) = run.todo.pop() {
            let dom = &mut self.dom;
            let load = &mut dom.loading;
            match op {
                Discover(ResourceChange::DetachLink(node), _) => dom.detach_link(node),
                Discover(ResourceChange::Link(node), parser) => self.prepare_link(node, parser),
                Discover(ResourceChange::DetachFrame(node), _) => {
                    if let Some(old) = load.detach(node) {
                        runtime_log!(reporter, 1, "iframe.detached", {"node":format!("{node:?}"),"realm":old});
                        run.push(Drop(old));
                        self.cancel_frame_promises(old, run);
                    }
                }
                Discover(ResourceChange::Script(node), parser) => {
                    if dom.tree.connected(node)
                        && let Some(owner) = load.owner(dom.tree.document(node))
                    {
                        self.prepare_script(owner, node, parser, run);
                    }
                }
                Discover(ResourceChange::Frame(node), _) => {
                    if dom.tree.connected(node)
                        && let Some(owner) = load.owner(dom.tree.document(node))
                    {
                        self.prepare_frame(owner, node, run);
                    }
                }
                Navigate(realm, node, initial) => self.navigate_frame(realm, node, initial, run),
                Drop(old) => return Some(Step::new(Action::Drop, old)),
                Reject(realm, ticket, checkpoint) => {
                    let message = crate::api::fetch::network::FETCH_FAILURE;
                    return Some(Step {
                        target: ticket,
                        data: message.as_ptr(),
                        len: message.len(),
                        size: usize::from(checkpoint),
                        ..Step::new(Action::RejectTypeError, realm)
                    });
                }
                Create(mount, old) => {
                    // A rejection handler may have removed the frame or
                    // started a newer navigation before this continuation.
                    if old != 0
                        && load
                            .frames
                            .get(&mount.node)
                            .is_none_or(|c| c.active != old || c.ticket.is_some())
                    {
                        continue;
                    }
                    if load.documents.contains_key(&mount.parent) && dom.tree.connected(mount.node)
                    {
                        let parent = mount.parent;
                        runtime_log!(reporter, 1, "iframe.commit.requested", {"node":format!("{:?}",mount.node),"parent_realm":parent,"old_realm":old});
                        load.mounting = Some(mount);
                        return Some(Step {
                            target: old.into(),
                            ..Step::new(Action::Create, parent)
                        });
                    }
                }
                Script(realm, node, url, source, external) => {
                    let Some(doc) = load.documents.get_mut(&realm) else {
                        continue;
                    };
                    if !dom.tree.contains_id(node) || dom.tree.document(node) != doc.node {
                        continue;
                    }
                    runtime_log!(reporter, 1, "script.execution.started", {"realm":realm,"node":format!("{node:?}"),"url":pyv8c_web::network::http::diagnostic_url(&url),"source_bytes":source.len()});
                    doc.current.push(node);
                    dom.tree.set_current_script(doc.node, Some(node));
                    let step = Step {
                        url: url.as_ptr(),
                        size: url.len(),
                        data: source.as_ptr(),
                        len: source.len(),
                        result: Output {
                            brand: u32::from(external),
                            ..Default::default()
                        },
                        ..Step::new(Action::Script, realm)
                    };
                    run.source = Some((url, source));
                    return Some(step);
                }
                EvaluateModule(realm, node, mod_id) => {
                    let Some(doc) = load.documents.get(&realm) else {
                        continue;
                    };
                    if !dom.tree.contains_id(node) || dom.tree.document(node) != doc.node {
                        continue;
                    }
                    let doc_url = dom
                        .tree
                        .document_url(doc.node)
                        .unwrap_or_default()
                        .to_owned();
                    let step = Step {
                        target: mod_id,
                        url: doc_url.as_ptr(),
                        size: doc_url.len(),
                        ..Step::new(Action::EvaluateModule, realm)
                    };
                    run.source = Some((doc_url, String::new()));
                    return Some(step);
                }
                ModuleError(realm, node, msg, url, err_kind) => {
                    let Some(doc) = load.documents.get(&realm) else {
                        continue;
                    };
                    if !dom.tree.contains_id(node) || dom.tree.document(node) != doc.node {
                        continue;
                    }
                    let filename = if url.is_empty() {
                        dom.tree
                            .document_url(doc.node)
                            .unwrap_or_default()
                            .to_owned()
                    } else {
                        url
                    };
                    let step = Step {
                        target: 0,
                        data: msg.as_ptr(),
                        len: msg.len(),
                        url: filename.as_ptr(),
                        size: filename.len(),
                        result: Output {
                            brand: err_kind,
                            ..Default::default()
                        },
                        ..Step::new(Action::EvaluateModule, realm)
                    };
                    run.source = Some((filename, msg));
                    return Some(step);
                }
                Dispatch(realm, node, name) => {
                    let Some(doc) = load.documents.get(&realm) else {
                        continue;
                    };
                    if !dom.tree.contains_id(node) || dom.tree.document(node) != doc.node {
                        continue;
                    }
                    return Some(Step {
                        data: name.as_ptr().cast(),
                        ..self.target_step(realm, node, Action::Dispatch)?
                    });
                }
                Retain(realm, node, id) | Release(realm, node, id) => {
                    if !load.documents.contains_key(&realm) {
                        continue;
                    }
                    let action = if matches!(op, Retain(..)) {
                        Action::Retain
                    } else {
                        Action::Release
                    };
                    return Some(Step {
                        size: id as usize,
                        ..self.target_step(realm, node, action)?
                    });
                }
                Interactive(realm) => {
                    if let Some(doc) = load.documents.get(&realm)
                        && matches!(doc.phase, Phase::Deferred)
                    {
                        runtime_log!(reporter, 0, "document.ready_state", {"realm":realm,"state":"interactive"});
                        dom.tree.ready(doc.node, 1)?;
                        return Some(Step::event(realm, c"readystatechange", 0));
                    }
                }
                Pump(realm) => {
                    if let Some(step) = self.pump(realm, run) {
                        return Some(step);
                    }
                }
                DomContentLoaded(realm) => {
                    if let Some(doc) = load.documents.get_mut(&realm)
                        && doc.dom_content_loaded()
                    {
                        runtime_log!(reporter, 1, "document.dom_content_loaded.finished", {"realm":realm});
                    }
                }
                Load(realm) => {
                    if load
                        .documents
                        .get(&realm)
                        .is_some_and(|doc| matches!(doc.phase, Phase::Completing))
                    {
                        runtime_log!(reporter, 1, "document.load.started", {"realm":realm});
                        run.push(Finish(realm));
                        return Some(Step::event(realm, c"load", 1));
                    }
                }
                Finish(realm) => {
                    let Some(doc) = load.documents.get_mut(&realm) else {
                        continue;
                    };
                    if !doc.finish() {
                        continue;
                    }
                    runtime_log!(reporter, 1, "document.load.finished", {"realm":realm});
                    if let Some((parent, node)) = doc.parent
                        && let Some(frame) = load
                            .frames
                            .get_mut(&node)
                            .filter(|c| c.active == realm && c.ticket.is_none())
                    {
                        frame.waiting = false;
                        run.push(Dispatch(parent, node, c"load"));
                    }
                }
                Effect(realm, task_id) => {
                    return Some(Step {
                        target: task_id,
                        ..Step::new(Action::Effect, realm)
                    });
                }
            }
        }
        Some(Step::default())
    }
}
#[unsafe(no_mangle)]
extern "C" fn bindings_begin_load(s: &mut Session, origin: Realm, nested: bool) -> u64 {
    catch_unwind(AssertUnwindSafe(|| {
        let mut run = Run::default();
        if nested {
            run.todo.extend(
                s.dom
                    .loading
                    .changes
                    .drain(..)
                    .rev()
                    .map(|change| Operation::Discover(change, false)),
            );
            run.todo.extend(
                s.dom
                    .loading
                    .sync_effects
                    .drain(..)
                    .rev()
                    .map(|(r, id)| Operation::Effect(r, id)),
            );
        } else {
            run.push(Operation::Pump(origin));
        }
        let id = s.allocate_id();
        s.dom.loading.runs.insert(id, run);
        id
    }))
    .unwrap_or_default()
}
#[unsafe(no_mangle)]
extern "C" fn bindings_load_step(s: &mut Session, id: u64, out: *mut Step) -> bool {
    crate::reply(out, || {
        let mut run = s.dom.loading.runs.remove(&id)?;
        let result = s.advance(&mut run);
        s.dom.loading.runs.insert(id, run);
        result
    })
}
#[unsafe(no_mangle)]
extern "C" fn bindings_end_load(s: &mut Session, id: u64) {
    s.dom.loading.runs.remove(&id);
    s.dom.loading.mounting = None;
}
#[unsafe(no_mangle)]
extern "C" fn bindings_finish_script(s: &mut Session, realm: Realm) {
    if let Some(doc) = s.dom.loading.documents.get_mut(&realm) {
        doc.current.pop();
        s.dom
            .tree
            .set_current_script(doc.node, doc.current.last().copied());
    }
}
