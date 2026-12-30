use super::{
    Plan, identity, source,
    value::{Frame, Input, Snapshot, Value},
};
use serde::Serialize;
use std::{rc::Rc, slice};

enum Origin {
    Binding {
        slot: u32,
        target: u32,
        arguments: Vec<Snapshot>,
    },
    Property {
        brand: u32,
        kind: u32,
        key: Box<str>,
    },
}

impl Origin {
    fn arguments(&self) -> &[Snapshot] {
        match self {
            Self::Binding { arguments, .. } => arguments,
            Self::Property { .. } => &[],
        }
    }

    fn identify<'a>(&'a self, plan: &'a Plan) -> (&'a str, &'a str, &'static str, &'static str) {
        match self {
            Self::Binding { slot, target, .. } => identity(plan, *slot as usize, *target),
            Self::Property { brand, kind, key } => (
                plan.name(plan.interfaces[*brand as usize].name),
                key,
                super::filter::PROBES[*kind as usize],
                "property",
            ),
        }
    }
}

#[derive(Default, Serialize)]
struct Location {
    #[serde(serialize_with = "serialize_script")]
    script: Option<Rc<str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    script_id: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    line: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    column: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    is_eval: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    function: Option<Box<str>>,
}

fn serialize_script<S: serde::Serializer>(
    script: &Option<Rc<str>>,
    s: S,
) -> Result<S::Ok, S::Error> {
    script.as_deref().serialize(s)
}

impl Location {
    fn capture(frame: &Frame, last: &mut Option<Rc<str>>) -> Self {
        Self {
            script: cached_script(unsafe { source(frame.script, frame.script_length) }, last),
            script_id: (frame.script_id > 0).then_some(frame.script_id),
            line: (frame.line > 0).then_some(frame.line),
            column: (frame.column > 0).then_some(frame.column),
            is_eval: Some(frame.is_eval != 0),
            function: unsafe { source(frame.function, frame.function_length) }.map(Into::into),
        }
    }
}

fn cached_script(url: Option<&str>, last: &mut Option<Rc<str>>) -> Option<Rc<str>> {
    let url = url?;
    if last.as_deref() != Some(url) {
        *last = Some(url.into());
    }
    last.clone()
}

pub(super) struct Record {
    sequence: u64,
    call_id: u64,
    timestamp_ns: u128,
    realm_id: u32,
    generation: u32,
    depth: u32,
    origin: Origin,
    flags: u32,
    receiver: Snapshot,
    value: Snapshot,
    error: Option<Snapshot>,
    location: Location,
    caller: Option<Location>,
}

#[derive(Serialize)]
pub(super) struct Event<'a> {
    sequence: u64,
    call_id: u64,
    timestamp_ns: u128,
    page_id: u64,
    realm_id: u32,
    generation: u32,
    depth: u32,
    kind: &'static str,
    interface: &'a str,
    member: &'a str,
    route: &'static str,
    receiver: Value<'a>,
    arguments: Vec<Value<'a>>,
    value: Value<'a>,
    error: Option<Value<'a>>,
    outcome: &'static str,
    is_construct: bool,
    truncated: bool,
    phase: &'static str,
    #[serde(flatten)]
    location: &'a Location,
    #[serde(skip_serializing_if = "Option::is_none")]
    caller: Option<&'a Location>,
    style: super::Style,
    #[serde(skip_serializing_if = "Option::is_none")]
    probe_origin: Option<&'static str>,
}

impl Record {
    pub(super) fn capture(
        plan: &Plan,
        input: &Input,
        sequence: u64,
        timestamp_ns: u128,
        last: &mut Option<Rc<str>>,
        detailed: bool,
    ) -> Self {
        // Property probes have no callable slot and never borrow argument data.
        let mut origin = if let Some(p) = unsafe { input.property.as_ref() } {
            let key = String::from_utf16_lossy(unsafe { slice::from_raw_parts(p.key, p.length) });
            Origin::Property {
                brand: p.brand,
                kind: p.kind,
                key: key.into_boxed_str(),
            }
        } else {
            Origin::Binding {
                slot: input.slot,
                target: input.target,
                arguments: Vec::new(),
            }
        };
        let member = match &origin {
            Origin::Binding { slot, .. } => plan.name(plan.slots[*slot as usize].member),
            Origin::Property { key, .. } => key,
        };
        let hide = matches!(
            member,
            "cookie" | "password" | "authorization" | "setRequestHeader"
        );
        let preview = |v: &super::value::RawValue| {
            if hide {
                Snapshot::Tagged("redacted", None)
            } else {
                v.snapshot()
            }
        };
        // All frame and UTF-8 pointers are borrowed only for this callback.
        let (location, caller) = if detailed
            && let Some([top, outer]) = unsafe { input.frames.as_ref() }
        {
            let top = Location::capture(top, last);
            let caller = (top.script.is_none() && outer.script_length > 0)
                .then(|| Location::capture(outer, last));
            (top, caller)
        } else {
            let script = cached_script(unsafe { source(input.script, input.script_length) }, last);
            (
                Location {
                    script,
                    ..Location::default()
                },
                None,
            )
        };
        use pyv8c_web::Action;
        let value = if let Origin::Binding {
            slot, arguments, ..
        } = &mut origin
        {
            let args = unsafe { slice::from_raw_parts(input.args, input.count) };
            match plan.calls[*slot as usize].action {
                Action::Set => args
                    .first()
                    .map(preview)
                    .unwrap_or(Snapshot::Tagged("undefined", None)),
                Action::Get => preview(&input.value),
                _ => {
                    *arguments = args.iter().map(preview).collect();
                    preview(&input.value)
                }
            }
        } else if input.flags & (1 << 5) != 0 {
            Snapshot::Tagged("missing", None)
        } else {
            preview(&input.value)
        };
        Self {
            sequence,
            call_id: input.call_id,
            timestamp_ns,
            realm_id: input.realm,
            generation: input.generation,
            depth: input.depth,
            origin,
            flags: input.flags,
            receiver: input.receiver.snapshot(),
            value,
            error: (input.flags & 2 != 0).then(|| preview(&input.error)),
            location,
            caller,
        }
    }

    pub(super) fn event<'a>(
        &'a self,
        page_id: u64,
        plan: &'a Plan,
        style: super::Style,
        probe_origin: Option<&'static str>,
    ) -> Event<'a> {
        let (interface, member, kind, route) = self.origin.identify(plan);
        Event {
            sequence: self.sequence,
            call_id: self.call_id,
            timestamp_ns: self.timestamp_ns,
            page_id,
            realm_id: self.realm_id,
            generation: self.generation,
            depth: self.depth,
            kind,
            interface,
            member,
            route,
            receiver: self.receiver.view(plan),
            arguments: self
                .origin
                .arguments()
                .iter()
                .map(|arg| arg.view(plan))
                .collect(),
            value: self.value.view(plan),
            error: self.error.as_ref().map(|e| e.view(plan)),
            outcome: if matches!(self.origin, Origin::Property { .. }) {
                "probe"
            } else if self.flags & 8 != 0 {
                "call"
            } else if self.error.is_some() {
                "throw"
            } else {
                "return"
            },
            is_construct: self.flags & 1 != 0,
            truncated: self.flags & 4 != 0,
            phase: if self.flags & 8 != 0 {
                "enter"
            } else {
                "complete"
            },
            location: &self.location,
            caller: self.caller.as_ref(),
            style,
            probe_origin,
        }
    }
}
