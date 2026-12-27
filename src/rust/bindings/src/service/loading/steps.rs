//! Each synchronous DOM invocation gets a separate continuation. Reentrancy
//! cannot consume actions belonging to a suspended parser or outer listener.
use super::*;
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
    Script(Realm, NodeId, String, String),
    Interactive(Realm),
    Pump(Realm),
    DomContentLoaded(Realm),
    Load(Realm),
    Finish(Realm),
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
        for (&realm, timeline) in &self.timelines {
            let mut pending = timeline.resources.pending_promises().peekable();
            if pending.peek().is_none() {
                continue;
            }
            let mut cursor = realm;
            while cursor != frame {
                let Some((parent, _)) = self
                    .services
                    .loading
                    .documents
                    .get(&cursor)
                    .and_then(|doc| doc.parent)
                else {
                    break;
                };
                cursor = parent;
            }
            if cursor == frame {
                requests.extend(pending.map(|ticket| (ticket, realm)));
            }
        }
        requests.sort_unstable();
        // One checkpoint for the whole batch; never run callbacks between
        // cancellations or while a nested DOM call has JS on the stack.
        for (i, (ticket, realm)) in requests.into_iter().rev().enumerate() {
            self.timelines
                .get_mut(&realm)
                .unwrap()
                .resources
                .cancel(ticket);
            run.push(Operation::Reject(realm, ticket, i == 0));
        }
    }

    fn pump(&mut self, realm: Realm, run: &mut Run) -> Option<Step> {
        let reporter = Reporter::for_session(self);
        let services = &mut self.services;
        let waiting = services.loading.waiting(realm);
        let doc = services.loading.documents.get_mut(&realm)?;
        if let Some((frame, id, result)) = doc.commits.pop_front() {
            if let Some(child) = services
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
        if doc
            .stylesheets
            .next(&mut services.tree, doc.node, realm, run)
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
                let next = services.tree.parse_step(parser);
                let mut step = Step::new(Action::Links, realm);
                if let Some(node) = next {
                    let change = match services.tree[node].name.as_str() {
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
                services.graph.links.clear();
                self.finish_links(&mut step.result)?;
                step.result.reactions = self.custom_elements.has_reactions(realm)
                    || self.custom_elements.has_any_reactions();
                (step.result.link_count != 0 || step.result.reactions).then_some(step)
            }
            Phase::Deferred => {
                runtime_log!(reporter, 1, "document.dom_content_loaded", {"realm":realm});
                doc.deferred();
                run.push(Operation::DomContentLoaded(realm));
                Some(Step::event(realm, c"DOMContentLoaded", 2))
            }
            Phase::Children => {
                services.tree.ready(doc.node, 2)?;
                runtime_log!(reporter, 0, "document.ready_state", {"realm":realm,"state":"complete"});
                doc.completing();
                run.push(Operation::Load(realm));
                Some(Step::event(realm, c"readystatechange", 0))
            }
            Phase::Completing | Phase::Idle => None,
        }
    }
    fn target_step(&mut self, realm: Realm, node: NodeId, kind: Action) -> Option<Step> {
        self.services.graph.links.clear();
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
            let services = &mut self.services;
            let load = &mut services.loading;
            match op {
                Discover(ResourceChange::DetachLink(node), _) => services.detach_link(node),
                Discover(ResourceChange::Link(node), parser) => self.prepare_link(node, parser),
                Discover(ResourceChange::DetachFrame(node), _) => {
                    if let Some(old) = load.detach(node) {
                        runtime_log!(reporter, 1, "iframe.detached", {"node":format!("{node:?}"),"realm":old});
                        run.push(Drop(old));
                        self.cancel_frame_promises(old, run);
                    }
                }
                Discover(ResourceChange::Script(node), parser) => {
                    if services.tree.connected(node)
                        && let Some(owner) = load.owner(services.tree.document(node))
                    {
                        self.prepare_script(owner, node, parser, run);
                    }
                }
                Discover(ResourceChange::Frame(node), _) => {
                    if services.tree.connected(node)
                        && let Some(owner) = load.owner(services.tree.document(node))
                    {
                        self.prepare_frame(owner, node, run);
                    }
                }
                Navigate(realm, node, initial) => self.navigate_frame(realm, node, initial, run),
                Drop(old) => return Some(Step::new(Action::Drop, old)),
                Reject(realm, ticket, checkpoint) => {
                    let message = crate::data::network::FETCH_FAILURE;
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
                    if load.documents.contains_key(&mount.parent)
                        && services.tree.connected(mount.node)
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
                Script(realm, node, url, source) => {
                    let Some(doc) = load.documents.get_mut(&realm) else {
                        continue;
                    };
                    if !services.tree.contains_id(node) || services.tree.document(node) != doc.node
                    {
                        continue;
                    }
                    runtime_log!(reporter, 1, "script.execution.started", {"realm":realm,"node":format!("{node:?}"),"url":pyv8c_web::http::diagnostic_url(&url),"source_bytes":source.len()});
                    doc.current.push(node);
                    services.tree.set_current_script(doc.node, Some(node));
                    let step = Step {
                        url: url.as_ptr(),
                        size: url.len(),
                        data: source.as_ptr(),
                        len: source.len(),
                        ..Step::new(Action::Script, realm)
                    };
                    run.source = Some((url, source));
                    return Some(step);
                }
                Dispatch(realm, node, name) => {
                    let Some(doc) = load.documents.get(&realm) else {
                        continue;
                    };
                    if !services.tree.contains_id(node) || services.tree.document(node) != doc.node
                    {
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
                        services.tree.ready(doc.node, 1)?;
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
                s.services
                    .loading
                    .changes
                    .drain(..)
                    .rev()
                    .map(|change| Operation::Discover(change, false)),
            );
        } else {
            run.push(Operation::Pump(origin));
        }
        let id = s.allocate_id();
        s.services.loading.runs.insert(id, run);
        id
    }))
    .unwrap_or_default()
}
#[unsafe(no_mangle)]
extern "C" fn bindings_load_step(s: &mut Session, id: u64, out: *mut Step) -> bool {
    crate::reply(out, || {
        let mut run = s.services.loading.runs.remove(&id)?;
        let result = s.advance(&mut run);
        s.services.loading.runs.insert(id, run);
        result
    })
}
#[unsafe(no_mangle)]
extern "C" fn bindings_end_load(s: &mut Session, id: u64) {
    s.services.loading.runs.remove(&id);
    s.services.loading.mounting = None;
}
#[unsafe(no_mangle)]
extern "C" fn bindings_finish_script(s: &mut Session, realm: Realm) {
    if let Some(doc) = s.services.loading.documents.get_mut(&realm) {
        doc.current.pop();
        s.services
            .tree
            .set_current_script(doc.node, doc.current.last().copied());
    }
}
