//! Owner-local EventSource (Server-Sent Events) state, validation, and task-queue delivery.
use crate::api::messaging::{EventMeta, delivery::Delivery};
use crate::bridge::arguments::{Action, Arg, DataObject, Input, Inputs, Return, Session};
use crate::bridge::commands::{Command, Op};
use crate::bridge::resources::Command as ResourceCommand;
use crate::resource_abi as abi;
use crate::runtime::objects::Cleanup;
use pyv8c_web::network::event_source::resolve_sse_url;
use pyv8c_web::runtime::events::{event as make_event, message_event};
use std::collections::{HashMap, VecDeque};

enum Queued {
    Open {
        origin: String,
    },
    Message {
        event_type: String,
        last_event_id: String,
        body: abi::Buffer,
    },
    Error,
    Closed,
}

struct Source {
    realm: u32,
    ticket: u64,
    url: String,
    origin: String,
    with_credentials: bool,
    ready_state: u8,
    closed_enqueued: bool,
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) outbox: Vec<ResourceCommand>,
    sources: HashMap<u64, Source>,
    by_ticket: HashMap<u64, u64>,
    ready: HashMap<u32, VecDeque<(u64, Queued)>>,
    leases: HashMap<u64, abi::Buffer>,
}

pub(crate) fn signature(owner: &str, key: &str, action: Action) -> Option<Inputs> {
    use Input::*;
    if owner != "EventSource" {
        return None;
    }
    Some(match (key, action) {
        ("constructor", Action::Construct) => &[
            Text,
            Dictionary(
                "EventSourceInit",
                &[("withCredentials", Optional(&Boolean, Some("false")))],
            ),
        ],
        ("url" | "withCredentials" | "readyState", Action::Get) | ("close", Action::Method) => &[],
        _ => return None,
    })
}

fn text(value: &str) -> Return {
    Return::Text(value.encode_utf16().collect())
}

pub(crate) fn execute(
    s: &mut Session,
    key: &str,
    action: Action,
    id: u64,
    realm: u32,
    args: &[Arg<'_>],
) -> Option<Return> {
    if action == Action::Construct {
        if !s.timelines.contains_key(&realm) {
            return Some(Return::Exception(
                "InvalidStateError",
                "EventSource realm is inactive.",
            ));
        }
        let (url_units, with_credentials) = match args {
            [Arg::Text(url_units)] => (url_units, false),
            [Arg::Text(url_units), Arg::Boolean(with_credentials)] => {
                (url_units, *with_credentials)
            }
            _ => return None,
        };
        let raw_url = String::from_utf16_lossy(url_units);
        let base = s
            .timelines
            .get(&realm)?
            .window
            .and_then(|(_, doc)| s.dom.base_uri(doc))
            .or_else(|| s.messages.worker().map(|w| w.url.clone()));
        let Ok(resolved) = resolve_sse_url(&raw_url, base.as_deref()) else {
            return Some(Return::Exception(
                "SyntaxError",
                "Failed to construct 'EventSource': The URL is invalid.",
            ));
        };
        let origin = s
            .dom
            .loading
            .origin(realm)
            .or_else(|| s.messages.worker().map(|w| w.origin.as_str()))
            .unwrap_or("null")
            .to_owned();
        let handle = s.insert_owned(
            Cleanup::EventSource(realm),
            pyv8c_web::runtime::events::target_for("EventSource"),
        );
        let ticket = s.allocate_id();
        s.effects
            .queue_related_commands(handle, vec![Command::new(Op::Hold, handle, 0)]);
        s.event_sources.sources.insert(
            handle,
            Source {
                realm,
                ticket,
                url: resolved.clone(),
                origin: String::new(),
                with_credentials,
                ready_state: 0,
                closed_enqueued: false,
            },
        );
        s.event_sources.by_ticket.insert(ticket, handle);
        s.event_sources.outbox.push(ResourceCommand {
            ticket,
            kind: abi::SSE_CONNECT,
            flags: if with_credentials {
                abi::SSE_WITH_CREDENTIALS_FLAG
            } else {
                0
            },
            url: resolved,
            origin,
            ..Default::default()
        });
        return Some(Return::Bound(handle));
    }

    match (key, action, args) {
        ("url", Action::Get, []) => Some(text(&s.event_sources.sources.get(&id)?.url)),
        ("withCredentials", Action::Get, []) => Some(Return::Boolean(
            s.event_sources.sources.get(&id)?.with_credentials,
        )),
        ("readyState", Action::Get, []) => Some(Return::Number(f64::from(
            s.event_sources.sources.get(&id)?.ready_state,
        ))),
        ("close", Action::Method, []) => {
            s.event_sources.close(id);
            Some(Return::Undefined)
        }
        _ => None,
    }
}

impl State {
    pub(crate) fn is_source(&self, handle: u64) -> bool {
        self.sources.contains_key(&handle)
    }

    pub(crate) fn has_pending(&self, realm: u32) -> bool {
        self.ready.get(&realm).is_some_and(|q| !q.is_empty())
    }

    // Selection only peeks. The payload leaves the FIFO when the owner takes it.
    pub(crate) fn next_delivery(&self, realm: u32) -> Option<u64> {
        Some(self.ready.get(&realm)?.front()?.0)
    }

    pub(crate) fn finish_delivery(&mut self, event: u64) {
        self.leases.remove(&event);
    }

    fn cancel_ticket(&mut self, ticket: u64) {
        let mut local = false;
        self.outbox.retain(|cmd| {
            if cmd.ticket != ticket {
                return true;
            }
            local |= cmd.kind == abi::SSE_CONNECT;
            false
        });
        if !local {
            self.outbox.push(ResourceCommand::cancel(ticket));
        }
    }

    pub(crate) fn close(&mut self, handle: u64) {
        let Some(es) = self.sources.get_mut(&handle) else {
            return;
        };
        if es.ready_state == 2 && es.closed_enqueued {
            return;
        }
        es.ready_state = 2;
        es.closed_enqueued = true;
        let realm = es.realm;
        let ticket = es.ticket;
        if let Some(queue) = self.ready.get_mut(&realm) {
            queue.retain(|(h, _)| *h != handle);
        }
        self.by_ticket.remove(&ticket);
        self.cancel_ticket(ticket);
    }

    pub(crate) fn release(&mut self, handle: u64) {
        let Some(es) = self.sources.remove(&handle) else {
            return;
        };
        self.by_ticket.remove(&es.ticket);
        if let Some(queue) = self.ready.get_mut(&es.realm) {
            queue.retain(|(h, _)| *h != handle);
        }
        if !es.closed_enqueued && es.ready_state != 2 {
            self.cancel_ticket(es.ticket);
        }
    }

    pub(crate) fn retire_realm(&mut self, realm: u32) {
        self.ready.remove(&realm);
        let handles: Vec<u64> = self
            .sources
            .iter()
            .filter_map(|(&id, es)| (es.realm == realm).then_some(id))
            .collect();
        for handle in handles {
            self.release(handle);
        }
    }

    pub(crate) fn on_resource_complete(
        &mut self,
        ticket: u64,
        response: &mut abi::Response,
    ) -> bool {
        if !matches!(response.kind, abi::SSE_OPEN..=abi::SSE_CLOSED) {
            return false;
        }
        let Some(handle) = self.by_ticket.get(&ticket).copied() else {
            return true;
        };
        let Some(es) = self.sources.get_mut(&handle) else {
            return true;
        };
        if es.closed_enqueued {
            return true;
        }
        let realm = es.realm;
        let item = match response.kind {
            abi::SSE_OPEN => {
                let Some(origin) = (unsafe { response.url.text() }).map(str::to_owned) else {
                    return false;
                };
                Queued::Open { origin }
            }
            abi::SSE_MESSAGE => {
                let Some(event_type) = (unsafe { response.url.text() }).map(str::to_owned) else {
                    return false;
                };
                let Some(last_event_id) =
                    (unsafe { response.status_text.text() }).map(str::to_owned)
                else {
                    return false;
                };
                Queued::Message {
                    event_type,
                    last_event_id,
                    body: std::mem::take(&mut response.body),
                }
            }
            abi::SSE_ERROR => Queued::Error,
            abi::SSE_CLOSED => {
                es.closed_enqueued = true;
                self.by_ticket.remove(&ticket);
                Queued::Closed
            }
            _ => unreachable!(),
        };
        self.ready
            .entry(realm)
            .or_default()
            .push_back((handle, item));
        true
    }
}

pub(crate) fn take_delivery(s: &mut Session, target: u64, realm: u32) -> Option<Delivery> {
    let queue = s.event_sources.ready.get_mut(&realm)?;
    if queue.front()?.0 != target {
        return None;
    }
    let (_, item) = queue.pop_front()?;
    let es = s.event_sources.sources.get_mut(&target)?;
    if es.ready_state == 2 {
        return None;
    }
    let time_stamp = s
        .timelines
        .get(&realm)
        .and_then(|t| t.clock.read("now"))
        .unwrap_or(0.0);
    let (event_handle, brand, flags, bytes) = match item {
        Queued::Message {
            event_type,
            last_event_id,
            body,
        } => {
            let brand = *s.plan.classes.get("MessageEvent")?;
            let mut ev = message_event(&event_type.encode_utf16().collect::<Vec<_>>());
            pyv8c_web::runtime::events::set_time_stamp(&mut ev, time_stamp);
            let origin = es.origin.encode_utf16().collect();
            let handle = s.insert_owned(Cleanup::Message, ev);
            s.messages.event_meta.insert(
                handle,
                EventMeta {
                    origin,
                    last_event_id: last_event_id.encode_utf16().collect(),
                    source: 0,
                },
            );
            (handle, brand, Delivery::UTF8_TEXT, body)
        }
        Queued::Open { origin } => {
            es.ready_state = 1;
            es.origin = origin;
            let brand = *s.plan.classes.get("Event")?;
            let mut ev = make_event(
                &"open".encode_utf16().collect::<Vec<_>>(),
                false,
                false,
                false,
                true,
            );
            pyv8c_web::runtime::events::set_time_stamp(&mut ev, time_stamp);
            (
                s.insert(ev),
                brand,
                Delivery::FAILED,
                abi::Buffer::default(),
            )
        }
        Queued::Error => {
            es.ready_state = 0;
            let brand = *s.plan.classes.get("Event")?;
            let mut ev = make_event(
                &"error".encode_utf16().collect::<Vec<_>>(),
                false,
                false,
                false,
                true,
            );
            pyv8c_web::runtime::events::set_time_stamp(&mut ev, time_stamp);
            (
                s.insert(ev),
                brand,
                Delivery::FAILED,
                abi::Buffer::default(),
            )
        }
        Queued::Closed => {
            es.ready_state = 2;
            let brand = *s.plan.classes.get("Event")?;
            let mut ev = make_event(
                &"error".encode_utf16().collect::<Vec<_>>(),
                false,
                false,
                false,
                true,
            );
            pyv8c_web::runtime::events::set_time_stamp(&mut ev, time_stamp);
            (
                s.insert(ev),
                brand,
                Delivery::FAILED | Delivery::RELEASE_HOLD,
                abi::Buffer::default(),
            )
        }
    };
    let data = bytes.as_ref().as_ptr();
    let byte_count = bytes.as_ref().len();
    if byte_count != 0 {
        s.event_sources.leases.insert(event_handle, bytes);
    }
    Some(Delivery {
        bytes: data,
        byte_count,
        flags,
        event: DataObject {
            handle: event_handle,
            brand,
        },
        objects: std::ptr::null(),
        object_count: 0,
        ports: std::ptr::null(),
        port_count: 0,
    })
}
