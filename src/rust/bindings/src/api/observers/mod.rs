//! Web IDL and wrapper identities. See web/runtime/layout_observers for the algorithms.
mod intersection;
mod resize;
use crate::bridge::arguments::{Action, Arg, DataObject, Input, Inputs, Return, Session};
use crate::bridge::commands::{Command, Op};
use crate::runtime::objects::Cleanup;
use pyv8c_web::graphics::geometry::rect;
use pyv8c_web::runtime::layout_observers::*;
use std::{collections::HashMap, time::Instant};
#[derive(Default)]
pub(crate) struct State {
    owners: HashMap<u64, u32>,
    pub(crate) groups: HashMap<u32, Group>,
    resize_entries: HashMap<u64, resize::ResizeEntryData>,
    io_entries: HashMap<u64, (u64, IntersectionSnapshot)>,
}
impl State {
    fn group(&mut self, handle: u64) -> Option<&mut Group> {
        self.groups.get_mut(self.owners.get(&handle)?)
    }
    fn register(&mut self, handle: u64, realm: u32) -> &mut Group {
        self.owners.insert(handle, realm);
        self.groups.entry(realm).or_default()
    }
    pub(crate) fn release_object(&mut self, id: u64) {
        if let Some(realm) = self.owners.remove(&id) {
            if let Some(group) = self.groups.get_mut(&realm) {
                group.discard(id);
                if group.resize.is_empty() && group.intersection.is_empty() {
                    self.groups.remove(&realm);
                }
            }
        } else if self.resize_entries.remove(&id).is_none() {
            self.io_entries.remove(&id);
        }
    }
    pub(crate) fn release_node(&mut self, node: pyv8c_web::dom::tree::NodeId) {
        for group in self.groups.values_mut() {
            group.forget_target(node);
        }
    }
    pub(crate) fn retire(&mut self, realm: u32) {
        if let Some(group) = self.groups.remove(&realm) {
            for id in group.resize.keys().chain(group.intersection.keys()) {
                self.owners.remove(id);
            }
        }
        for group in self.groups.values_mut() {
            group.sizes.invalidate();
            group.intersections.invalidate();
        }
    }
}
fn subscriptions(session: &mut Session, receiver: u64, commands: Vec<Command>) -> Option<Return> {
    if commands.is_empty() {
        return Some(Return::Undefined);
    }
    session.objects.track_effects(receiver);
    session.effects.queue_related_commands(receiver, commands);
    Some(Return::UndefinedAndRetain(receiver))
}
fn entry(session: &mut Session, name: &'static str, brand: u32, target: u64) -> DataObject {
    let handle = session.insert_owned(
        Cleanup::LayoutObserver,
        pyv8c_web::Object::host_object(name),
    );
    session.objects.track_effects(handle);
    session
        .effects
        .queue_related_commands(handle, vec![Command::new(Op::Link, handle, target)]);
    DataObject { handle, brand }
}
pub(crate) use intersection::intersection_entries;
pub(crate) use resize::resize_entries;
pub(crate) fn signature(owner: &str, key: &str, action: Action) -> Option<Inputs> {
    use Action::*;
    use Input::*;
    Some(match (owner, key, action) {
        ("Window", "requestAnimationFrame" | "webkitRequestAnimationFrame", Method) => {
            &[Callback("FrameRequestCallback")]
        }
        ("Window", "cancelAnimationFrame" | "webkitCancelAnimationFrame", Method) => &[Long],
        ("DedicatedWorkerGlobalScope", "requestAnimationFrame", Method) => {
            &[Callback("FrameRequestCallback")]
        }
        ("DedicatedWorkerGlobalScope", "cancelAnimationFrame", Method) => &[Long],
        _ => {
            return resize::signature(owner, key, action)
                .or_else(|| intersection::signature(owner, key, action));
        }
    })
}
fn to_i32(value: f64) -> i32 {
    if !value.is_finite() || value == 0.0 {
        0
    } else {
        value.trunc().rem_euclid(4_294_967_296.0) as u32 as i32
    }
}
pub(crate) fn execute(
    session: &mut Session,
    owner: &str,
    key: &str,
    action: Action,
    receiver: u64,
    realm: u32,
    args: &[Arg<'_>],
) -> Option<Return> {
    use Action::*;
    match (owner, key, action) {
        ("Window", "requestAnimationFrame" | "webkitRequestAnimationFrame", Method)
        | ("DedicatedWorkerGlobalScope", "requestAnimationFrame", Method) => {
            let now = Instant::now();
            let id = session.timelines.get_mut(&realm)?.frames.schedule(now)?;
            Some(Return::ScheduleCallback(id))
        }
        ("Window", "cancelAnimationFrame" | "webkitCancelAnimationFrame", Method)
        | ("DedicatedWorkerGlobalScope", "cancelAnimationFrame", Method) => {
            let [Arg::Number(value)] = args else {
                return None;
            };
            let id = to_i32(*value);
            let cancelled = session
                .timelines
                .get_mut(&realm)
                .is_some_and(|t| t.frames.cancel(id));
            Some(Return::CancelCallback(if cancelled {
                id as u32
            } else {
                0
            }))
        }
        ("ResizeObserver" | "ResizeObserverEntry" | "ResizeObserverSize", _, _) => {
            resize::execute(session, owner, key, action, receiver, realm, args)
        }
        _ => intersection::execute(session, owner, key, action, receiver, realm, args),
    }
}
