//! Abort state and dependencies are owner-local. Keep the opaque JS payload
//! on each wrapper; an abort first publishes all reasons, then runs steps.
use super::{Args, Kind, Output, Session, events};
use pyv8c_web::{exception::DomException, http::Request};
use std::{
    collections::{BTreeSet, HashMap},
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Signals {
    records: HashMap<u64, Signal>,
    associated: HashMap<u64, u64>,
    pending_commands: HashMap<u64, Vec<Command>>,
    watched: HashMap<u64, BTreeSet<u64>>,
    deadlines: HashMap<u32, BTreeSet<(Instant, u64)>>,
    // Borrowed only until the adapter copies the commands (before reentry).
    commands: Vec<Command>,
}

#[derive(Default)]
struct Signal {
    aborted: bool,
    observed: bool,
    sources: BTreeSet<u64>,
    dependents: BTreeSet<u64>,
    targets: BTreeSet<u64>,
}

#[repr(u32)]
#[derive(Clone, Copy)]
enum Op {
    Create,
    Link,
    Unlink,
    StoreArgument,
    StoreObject,
    CopyValue,
    Release,
    Reject,
    Dispatch,
    Hold,
    Subscribe,
    Unsubscribe,
    DispatchEvent,
    Continue,
}
#[repr(C)]
pub(crate) struct Command {
    op: Op,
    destination: u32,
    object: u64,
    value: u64,
    name: *const std::ffi::c_char,
}
const _: () = assert!(size_of::<Command>() == 32);
pub(crate) fn create_cmd(brand: u32, object: u64) -> Command {
    Command {
        op: Op::Create,
        destination: brand,
        object,
        value: 0,
        name: std::ptr::null(),
    }
}
pub(super) fn store_object_cmd(brand: u32, object: u64, value: u64) -> Command {
    Command {
        op: Op::StoreObject,
        destination: brand,
        object,
        value,
        name: std::ptr::null(),
    }
}
pub(crate) fn dispatch_event_cmd(target: u64, event: u64) -> Command {
    Command {
        op: Op::DispatchEvent,
        destination: 0,
        object: target,
        value: event,
        name: std::ptr::null(),
    }
}
pub(super) fn dispatch_name_cmd(target: u64, name: *const std::ffi::c_char) -> Command {
    Command {
        op: Op::Dispatch,
        destination: 0,
        object: target,
        value: 0,
        name,
    }
}
pub(crate) fn continue_cmd(token: u64) -> Command {
    Command {
        op: Op::Continue,
        destination: 0,
        object: 0,
        value: token,
        name: std::ptr::null(),
    }
}
impl Command {
    fn new(op: Op, object: u64, value: u64) -> Self {
        Self {
            op,
            destination: 0,
            object,
            value,
            name: std::ptr::null(),
        }
    }
}
impl Signals {
    pub(crate) fn store_commands(&mut self, cmds: Vec<Command>) -> Output {
        self.commands = cmds;
        Output::slice(Kind::Commands, &self.commands)
    }
    pub(super) fn queue_related_commands(&mut self, owner: u64, cmds: Vec<Command>) {
        self.pending_commands.insert(owner, cmds);
    }
    pub(super) fn has_pending_commands(&self, owner: u64) -> bool {
        self.pending_commands.contains_key(&owner)
    }
    pub(super) fn dispatch_command(
        &mut self,
        object: u64,
        name: *const std::ffi::c_char,
    ) -> Output {
        self.commands.clear();
        self.commands.push(Command {
            op: Op::Dispatch,
            destination: 0,
            object,
            value: 0,
            name,
        });
        Output::slice(Kind::Commands, &self.commands)
    }
    // A dependent with a live abort listener must survive collection while a
    // source can notify it. Unobserved dependents remain weak in that direction.
    pub(super) fn changed(&mut self, target: &pyv8c_web::Object, id: u64) -> bool {
        let Some(record) = self.records.get_mut(&id) else {
            return false;
        };
        if record.aborted || record.sources.is_empty() {
            return false;
        }
        let observed = events::has_abort_listener(target);
        if record.observed == observed {
            return false;
        }
        record.observed = observed;
        true
    }
    fn subscription(&mut self, id: u64) {
        let Some(record) = self.records.get(&id) else {
            return;
        };
        let op = if record.observed {
            Op::Subscribe
        } else {
            Op::Unsubscribe
        };
        for &source in &record.sources {
            self.commands.push(Command::new(op, source, id));
        }
    }
    pub(super) fn watch(&mut self, receiver: u64, id: u64) -> Option<()> {
        self.records.get_mut(&id)?.targets.insert(receiver);
        self.watched.entry(receiver).or_default().insert(id);
        Some(())
    }
    pub(super) fn unwatch(&mut self, receiver: u64, id: u64) {
        if let Some(record) = self.records.get_mut(&id) {
            record.targets.remove(&receiver);
        }
        if let Some(ids) = self.watched.get_mut(&receiver) {
            ids.remove(&id);
            if ids.is_empty() {
                self.watched.remove(&receiver);
            }
        }
    }
    pub(super) fn release(&mut self, id: u64) {
        self.associated.remove(&id);
        if let Some(ids) = self.watched.remove(&id) {
            for id2 in ids {
                if let Some(record) = self.records.get_mut(&id2) {
                    record.targets.remove(&id);
                }
            }
        }
        if let Some(state) = self.records.remove(&id) {
            for source in state.sources {
                if let Some(record) = self.records.get_mut(&source) {
                    record.dependents.remove(&id);
                }
            }
        }
    }
    fn output(&self, value: u64) -> Output {
        let mut out = Output::slice(Kind::Commands, &self.commands);
        out.value = value;
        out
    }
}

pub(crate) fn aborted(session: &Session, id: u64) -> bool {
    session
        .effects
        .signals
        .records
        .get(&id)
        .is_some_and(|s| s.aborted)
}

fn create(session: &mut Session) -> u64 {
    let id = session.insert(events::target_for("AbortSignal"));
    session
        .effects
        .signals
        .records
        .insert(id, Signal::default());
    id
}

// A Request gets its own dependent signal even for constructor/clone paths
// that never read .signal. The adapter materializes this edge after binding.
pub(crate) fn attach(session: &mut Session, owner: u64) -> bool {
    if session.effects.signals.associated.contains_key(&owner) {
        return false;
    }
    let Some(req) = session
        .objects
        .get_mut(&owner)
        .and_then(Request::object_mut)
    else {
        return false;
    };
    let parent = req.signal;
    let id = create(session);
    if let Some(r) = session
        .objects
        .get_mut(&owner)
        .and_then(Request::object_mut)
    {
        r.signal = Some(id);
    }
    session.effects.signals.associated.insert(owner, id);
    // The source is re-read by bindings_related before any JS can run.
    if let Some(parent) = parent {
        session
            .effects
            .signals
            .records
            .get_mut(&id)
            .unwrap()
            .sources
            .insert(parent);
    }
    true
}

fn init(s: &mut Session, id: u64, inputs: &[u64]) -> Option<()> {
    let brand = *s.plan.classes.get("AbortSignal")?;
    let signals = &mut s.effects.signals;
    signals.commands.clear();
    signals.commands.push(Command {
        destination: brand,
        ..Command::new(Op::Create, id, 0)
    });
    // Flatten composites. The first already-aborted input wins, otherwise
    // sources notify their dependents in insertion (monotonic handle) order.
    let mut sources = BTreeSet::new();
    for &source in inputs {
        let record = signals.records.get(&source)?;
        if record.aborted {
            signals.records.get_mut(&id)?.aborted = true;
            signals
                .commands
                .push(Command::new(Op::CopyValue, id, source));
            return Some(());
        }
        if record.sources.is_empty() {
            sources.insert(source);
        } else {
            sources.extend(record.sources.iter().copied());
        }
    }
    for &source in &sources {
        signals.records.get_mut(&source)?.dependents.insert(id);
        signals.commands.push(Command::new(Op::Link, id, source));
    }
    signals.records.get_mut(&id)?.sources = sources;
    Some(())
}

#[unsafe(no_mangle)]
extern "C" fn bindings_related(s: &mut Session, owner: u64, out: *mut Output) -> bool {
    crate::reply(out, || {
        if s.is_canvas_context(owner) {
            let (removed, added) = s.canvas_gradient_diff(owner);
            let signals = &mut s.effects.signals;
            signals.commands.clear();
            for id in removed {
                signals.commands.push(Command::new(Op::Unlink, owner, id));
            }
            for id in added {
                signals.commands.push(Command::new(Op::Link, owner, id));
            }
            return Some(signals.output(0));
        }
        let signals = &mut s.effects.signals;
        if let Some(cmds) = signals.pending_commands.remove(&owner) {
            return Some(signals.store_commands(cmds));
        }
        if signals.records.contains_key(&owner) {
            signals.commands.clear();
            signals.subscription(owner);
            return Some(signals.output(0));
        }
        let id = *signals.associated.get(&owner)?;
        let parents = std::mem::take(&mut signals.records.get_mut(&id)?.sources);
        init(s, id, &parents.into_iter().collect::<Vec<_>>())?;
        let signals = &mut s.effects.signals;
        signals.commands.push(Command::new(Op::Link, owner, id));
        Some(signals.output(0))
    })
}

pub(crate) fn deadline(s: &Session, realm: u32) -> Option<Instant> {
    s.effects
        .signals
        .deadlines
        .get(&realm)?
        .first()
        .map(|(when, _)| *when)
}
pub(crate) fn take_due(s: &mut Session, realm: u32) -> Option<u64> {
    let deadlines = s.effects.signals.deadlines.get_mut(&realm)?;
    if deadlines.first()?.0 > Instant::now() {
        return None;
    }
    deadlines.pop_first().map(|(_, id)| id)
}
pub(crate) fn retire(s: &mut Session, realm: u32) {
    s.effects.signals.deadlines.remove(&realm);
}
#[unsafe(no_mangle)]
extern "C" fn bindings_deadline(s: &mut Session, id: u64, out: *mut Output) -> bool {
    crate::reply(out, || {
        s.effects.signals.commands.clear();
        abort(s, id, Reason::Timeout, true)?;
        Some(s.effects.signals.output(0))
    })
}

enum Reason {
    Argument,
    Default,
    Timeout,
}
fn abort(s: &mut Session, id: u64, reason: Reason, dispatch: bool) -> Option<()> {
    if aborted(s, id) {
        return Some(());
    }
    let command = match reason {
        Reason::Argument => Command::new(Op::StoreArgument, id, 0),
        Reason::Default | Reason::Timeout => {
            let (name, message) = match reason {
                Reason::Timeout => ("TimeoutError", "signal timed out"),
                _ => ("AbortError", "signal is aborted without reason"),
            };
            let brand = *s.plan.classes.get("DOMException")?;
            let object = s.insert(DomException::new(message.into(), name.into()).into_object());
            Command {
                destination: brand,
                ..Command::new(Op::StoreObject, id, object)
            }
        }
    };
    let signals = &mut s.effects.signals;
    signals.commands.push(command);
    let source = signals.records.get_mut(&id)?;
    source.aborted = true;
    if !dispatch {
        return Some(());
    }
    let mut all = vec![id];
    for child in std::mem::take(&mut source.dependents) {
        let Some(record) = signals.records.get_mut(&child) else {
            continue;
        };
        if record.aborted {
            continue;
        }
        record.aborted = true;
        signals
            .commands
            .push(Command::new(Op::CopyValue, child, id));
        all.push(child);
    }
    for current in all {
        let signals = &mut s.effects.signals;
        let record = signals.records.get_mut(&current)?;
        let targets = std::mem::take(&mut record.targets);
        let observed = record.observed;
        for source in std::mem::take(&mut record.sources) {
            if observed {
                signals
                    .commands
                    .push(Command::new(Op::Unsubscribe, source, current));
            }
            if let Some(record) = signals.records.get_mut(&source) {
                record.dependents.remove(&current);
            }
            signals
                .commands
                .push(Command::new(Op::Unlink, current, source));
        }
        for target in targets {
            signals.unwatch(target, current);
            if let Some(wrapper) = s.objects.get_mut(&target) {
                for callback in events::detach(wrapper, current) {
                    signals
                        .commands
                        .push(Command::new(Op::Release, target, callback));
                }
                if signals.changed(wrapper, target) {
                    signals.subscription(target);
                }
                signals
                    .commands
                    .push(Command::new(Op::Unlink, target, current));
            }
        }
        for (realm, ticket) in crate::data::network::abort(s, current) {
            s.effects.signals.commands.push(Command {
                destination: realm,
                ..Command::new(Op::Reject, current, ticket)
            });
        }
        s.effects.signals.commands.push(Command {
            name: c"abort".as_ptr(),
            ..Command::new(Op::Dispatch, current, 0)
        });
    }
    Some(())
}

pub(super) fn operation(
    s: &mut Session,
    owner: &str,
    key: &str,
    args: &Args,
    values: &[u64],
) -> Option<Output> {
    let receiver = args.receiver;
    let is_aborted = aborted(s, receiver);
    let signals = &mut s.effects.signals;
    signals.commands.clear();
    match key {
        "constructor" => {
            let controller = s.insert(events::controller());
            let signal = create(s);
            s.effects.signals.associated.insert(controller, signal);
            Some(Output {
                related: signal,
                ..Output::new(Kind::Bind, controller)
            })
        }
        "signal" => Some(Output::new(
            Kind::Reference,
            *signals.associated.get(&receiver)?,
        )),
        "reason" if is_aborted => Some(Output::new(Kind::Detail, 0)),
        "throwIfAborted" if is_aborted => Some(Output::new(Kind::ThrowValue, receiver)),
        "reason" | "throwIfAborted" => Some(Output::default()),
        "aborted" => Some(Output::boolean(is_aborted)),
        "abort" => {
            let controller = owner == "AbortController";
            let id = if controller {
                *signals.associated.get(&receiver)?
            } else {
                let id = create(s);
                init(s, id, &[])?;
                id
            };
            let reason = if args.present == 0 {
                Reason::Default
            } else {
                Reason::Argument
            };
            abort(s, id, reason, controller)?;
            Some(s.effects.signals.output(if controller { 0 } else { id }))
        }
        "any" => {
            let id = create(s);
            init(s, id, values)?;
            Some(s.effects.signals.output(id))
        }
        "timeout" => {
            let delay = f64::from_bits(*values.first()?).trunc();
            if !(0.0..18446744073709551616.0).contains(&delay) {
                return None;
            }
            let id = create(s);
            init(s, id, &[])?;
            let realm = u32::try_from(args.argument).ok()?;
            let duration = Duration::from_millis(delay as u64);
            let signals = &mut s.effects.signals;
            if s.timelines.contains_key(&realm)
                && let Some(at) = Instant::now().checked_add(duration)
            {
                signals.deadlines.entry(realm).or_default().insert((at, id));
                signals.commands.push(Command::new(Op::Hold, id, 0));
            }
            Some(signals.output(id))
        }
        _ => None,
    }
}
