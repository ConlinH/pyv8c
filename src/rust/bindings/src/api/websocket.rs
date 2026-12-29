//! Owner-local WebSocket state, validation, framing handoff, and task-queue delivery.
use crate::api::messaging::{EventMeta, delivery::Delivery};
use crate::bridge::arguments::{Action, Arg, DataObject, Input, Inputs, Return, Session, publish};
use crate::bridge::commands::{Command, Op};
use crate::bridge::resources::Command as ResourceCommand;
use crate::resource_abi as abi;
use crate::runtime::objects::Cleanup;
use pyv8c_web::network::websocket::{
    clamp_u16, resolve_ws_url, validate_close_args, validate_protocols,
};
use pyv8c_web::primitives::binary::Blob;
use pyv8c_web::runtime::events::{CloseInfo, close_event, event as make_event, message_event};
use std::collections::{HashMap, VecDeque};

#[derive(Clone, Copy, PartialEq, Eq)]
enum BinaryType {
    Blob,
    ArrayBuffer,
}

enum Queued {
    Open {
        protocol: String,
        extensions: String,
    },
    Text(Vec<u8>),
    Binary(Vec<u8>),
    Error,
    Closed {
        was_clean: bool,
        code: u16,
        reason: String,
    },
}

struct Socket {
    realm: u32,
    ticket: u64,
    url: String,
    origin: String,
    ready_state: u8,
    buffered_amount: usize,
    protocol: String,
    extensions: String,
    binary_type: BinaryType,
    queue: VecDeque<Queued>,
    closed_enqueued: bool,
}

struct Lease {
    _bytes: Vec<u8>,
    _objects: Vec<DataObject>,
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) outbox: Vec<ResourceCommand>,
    sockets: HashMap<u64, Socket>,
    by_ticket: HashMap<u64, u64>,
    ready: VecDeque<(u32, u64)>,
    leases: HashMap<u64, Lease>,
}

impl State {
    pub(crate) fn is_socket(&self, handle: u64) -> bool {
        self.sockets.contains_key(&handle)
    }

    pub(crate) fn has_pending(&self, realm: u32) -> bool {
        self.ready
            .iter()
            .any(|&(r, h)| r == realm && self.sockets.get(&h).is_some_and(|w| !w.queue.is_empty()))
    }

    pub(crate) fn next_delivery(&mut self, realm: u32) -> Option<u64> {
        while let Some(pos) = self.ready.iter().position(|&(r, _)| r == realm) {
            let (_, handle) = self.ready.remove(pos)?;
            if self
                .sockets
                .get(&handle)
                .is_some_and(|w| !w.queue.is_empty())
            {
                return Some(handle);
            }
        }
        None
    }

    pub(crate) fn finish_delivery(&mut self, event: u64) {
        self.leases.remove(&event);
    }

    fn cancel_ticket(&mut self, ticket: u64) {
        if let Some(pos) = self.outbox.iter().position(|c| c.ticket == ticket) {
            self.outbox.remove(pos);
        } else {
            self.outbox.push(ResourceCommand::cancel(ticket));
        }
    }

    pub(crate) fn release(&mut self, handle: u64) {
        let Some(ws) = self.sockets.remove(&handle) else {
            return;
        };
        self.by_ticket.remove(&ws.ticket);
        self.ready.retain(|&(_, h)| h != handle);
        if !ws.closed_enqueued && ws.ready_state < 3 {
            self.cancel_ticket(ws.ticket);
        }
    }

    pub(crate) fn retire_realm(&mut self, realm: u32) {
        let handles: Vec<u64> = self
            .sockets
            .iter()
            .filter_map(|(&id, ws)| (ws.realm == realm).then_some(id))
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
        if !matches!(response.kind, abi::WS_OPEN..=abi::WS_CLOSED) {
            return false;
        }
        let Some(handle) = self.by_ticket.get(&ticket).copied() else {
            return true;
        };
        let Some(ws) = self.sockets.get_mut(&handle) else {
            return true;
        };
        if ws.closed_enqueued {
            return true;
        }
        let realm = ws.realm;
        match response.kind {
            abi::WS_OPEN => {
                let Some(protocol) = (unsafe { response.url.text() }).map(str::to_owned) else {
                    return false;
                };
                let Some(extensions) = (unsafe { response.status_text.text() }).map(str::to_owned)
                else {
                    return false;
                };
                ws.queue.push_back(Queued::Open {
                    protocol,
                    extensions,
                });
                self.ready.push_back((realm, handle));
            }
            abi::WS_TEXT => {
                let body = std::mem::take(&mut response.body);
                ws.queue.push_back(Queued::Text(body.as_ref().to_vec()));
                self.ready.push_back((realm, handle));
            }
            abi::WS_BINARY => {
                let body = std::mem::take(&mut response.body);
                ws.queue.push_back(Queued::Binary(body.as_ref().to_vec()));
                self.ready.push_back((realm, handle));
            }
            abi::WS_SENT => {
                let Some(text) = (unsafe { response.status_text.text() }) else {
                    return false;
                };
                let Ok(sent) = text.parse::<usize>() else {
                    return false;
                };
                ws.buffered_amount = ws.buffered_amount.saturating_sub(sent);
            }
            abi::WS_ERROR => {
                ws.queue.push_back(Queued::Error);
                self.ready.push_back((realm, handle));
            }
            abi::WS_CLOSED => {
                let Some(reason) = (unsafe { response.status_text.text() }).map(str::to_owned)
                else {
                    return false;
                };
                let code = u16::try_from(response.status).unwrap_or(1006);
                let was_clean = response.redirected != 0;
                ws.closed_enqueued = true;
                self.by_ticket.remove(&ticket);
                ws.queue.push_back(Queued::Closed {
                    was_clean,
                    code,
                    reason,
                });
                self.ready.push_back((realm, handle));
            }
            _ => unreachable!(),
        }
        true
    }
}

pub(crate) fn signature(owner: &str, key: &str, action: Action) -> Option<Inputs> {
    use Input::*;
    if owner != "WebSocket" {
        return None;
    }
    Some(match (key, action) {
        ("constructor", Action::Construct) => {
            &[Text, Optional(&Union(&[Text, Sequence(&Text)]), None)]
        }
        (
            "url" | "readyState" | "bufferedAmount" | "extensions" | "protocol" | "binaryType",
            Action::Get,
        ) => &[],
        ("binaryType", Action::Set) => &[Enum("BinaryType", &["blob", "arraybuffer"])],
        ("close", Action::Method) => &[Optional(&ClampedShort, None), Optional(&Text, None)],
        ("send", Action::Method) => &[Overloads(&[&[Text], &[Native("Blob")], &[Buffer], &[View]])],
        _ => return None,
    })
}

fn text(value: &str) -> Return {
    Return::Text(value.encode_utf16().collect())
}

fn decode_protocols(args: &[Arg<'_>]) -> Option<Vec<String>> {
    match args {
        [Arg::Missing] => Some(Vec::new()),
        [Arg::Text(units)] => Some(vec![String::from_utf16_lossy(units)]),
        [Arg::Group(count), rest @ ..] if rest.len() == *count => rest
            .iter()
            .map(|arg| match arg {
                Arg::Text(units) => Some(String::from_utf16_lossy(units)),
                _ => None,
            })
            .collect(),
        _ => None,
    }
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
                "WebSocket realm is inactive.",
            ));
        }
        let [Arg::Text(url_units), proto_args @ ..] = args else {
            return None;
        };
        let raw_url = String::from_utf16_lossy(url_units);
        let base = s
            .timelines
            .get(&realm)?
            .window
            .and_then(|(_, doc)| s.dom.base_uri(doc))
            .or_else(|| s.messages.worker().map(|w| w.url.clone()));
        let Ok(resolved) = resolve_ws_url(&raw_url, base.as_deref()) else {
            return Some(Return::Exception(
                "SyntaxError",
                "Failed to construct 'WebSocket': The URL is invalid.",
            ));
        };
        let raw_protocols = decode_protocols(proto_args)?;
        let Ok(protocols) = validate_protocols(&raw_protocols) else {
            return Some(Return::Exception(
                "SyntaxError",
                "Failed to construct 'WebSocket': Invalid subprotocol.",
            ));
        };
        let origin = s
            .dom
            .loading
            .serialized_origin(realm)
            .or_else(|| s.messages.worker().map(|w| w.origin.as_str()))
            .unwrap_or("null")
            .to_owned();
        let ws_handle = s.insert_owned(
            Cleanup::WebSocket(realm),
            pyv8c_web::runtime::events::target_for("WebSocket"),
        );
        let ticket = s.allocate_id();
        s.effects
            .queue_related_commands(ws_handle, vec![Command::new(Op::Hold, ws_handle, 0)]);
        s.websockets.sockets.insert(
            ws_handle,
            Socket {
                realm,
                ticket,
                url: resolved.ws_url,
                origin: resolved.origin,
                ready_state: 0,
                buffered_amount: 0,
                protocol: String::new(),
                extensions: String::new(),
                binary_type: BinaryType::Blob,
                queue: VecDeque::new(),
                closed_enqueued: false,
            },
        );
        s.websockets.by_ticket.insert(ticket, ws_handle);
        s.websockets.outbox.push(ResourceCommand {
            ticket,
            kind: abi::WS_CONNECT,
            url: resolved.http_url,
            origin,
            headers: protocols
                .into_iter()
                .map(|p| ("sec-websocket-protocol".to_owned(), p))
                .collect(),
            ..Default::default()
        });
        return Some(Return::Bound(ws_handle));
    }

    match (key, action, args) {
        ("url", Action::Get, []) => Some(text(&s.websockets.sockets.get(&id)?.url)),
        ("readyState", Action::Get, []) => Some(Return::Number(f64::from(
            s.websockets.sockets.get(&id)?.ready_state,
        ))),
        ("bufferedAmount", Action::Get, []) => Some(Return::Number(
            s.websockets.sockets.get(&id)?.buffered_amount as f64,
        )),
        ("extensions", Action::Get, []) => Some(text(&s.websockets.sockets.get(&id)?.extensions)),
        ("protocol", Action::Get, []) => Some(text(&s.websockets.sockets.get(&id)?.protocol)),
        ("binaryType", Action::Get, []) => {
            Some(text(match s.websockets.sockets.get(&id)?.binary_type {
                BinaryType::Blob => "blob",
                BinaryType::ArrayBuffer => "arraybuffer",
            }))
        }
        ("binaryType", Action::Set, [Arg::Enum(idx)]) => {
            let ws = s.websockets.sockets.get_mut(&id)?;
            ws.binary_type = match idx {
                0 => BinaryType::Blob,
                1 => BinaryType::ArrayBuffer,
                _ => return Some(Return::Undefined),
            };
            Some(Return::Undefined)
        }
        ("binaryType", Action::Set, [Arg::Missing]) => Some(Return::Undefined),
        ("send", Action::Method, args) => {
            let ready_state = s.websockets.sockets.get(&id)?.ready_state;
            if ready_state == 0 {
                return Some(Return::Exception(
                    "InvalidStateError",
                    "Failed to execute 'send' on 'WebSocket': Still in CONNECTING state.",
                ));
            }
            let (binary, blob) = match args {
                [Arg::Enum(0), Arg::Text(units)] => (
                    false,
                    Blob::from_bytes(String::from_utf16_lossy(units).into_bytes(), ""),
                ),
                [Arg::Enum(1), Arg::Handle(blob_id)] => {
                    let blob = Blob::get(s.objects.get(blob_id)?)?.clone();
                    (true, blob)
                }
                [Arg::Enum(2 | 3), Arg::Bytes(bytes)] => {
                    (true, Blob::from_bytes(bytes.to_vec(), ""))
                }
                _ => return None,
            };
            let len = blob.bytes().len();
            let ticket = {
                let ws = s.websockets.sockets.get_mut(&id)?;
                ws.buffered_amount = ws.buffered_amount.saturating_add(len);
                (ws.ready_state == 1).then_some(ws.ticket)
            };
            if let Some(ticket) = ticket {
                s.websockets.outbox.push(ResourceCommand {
                    ticket,
                    kind: abi::WS_SEND,
                    flags: if binary { abi::WS_BINARY_FLAG } else { 0 },
                    body: Some(blob),
                    ..Default::default()
                });
            }
            Some(Return::Undefined)
        }
        ("close", Action::Method, [code_arg, reason_arg]) => {
            let code = match code_arg {
                Arg::Missing => None,
                Arg::Number(n) => Some(clamp_u16(*n)),
                _ => return None,
            };
            let reason = match reason_arg {
                Arg::Missing => None,
                Arg::Text(units) => Some(String::from_utf16_lossy(units)),
                _ => return None,
            };
            let (code, reason) = match validate_close_args(code, reason.as_deref()) {
                Ok(validated) => validated,
                Err((name, message)) => return Some(Return::Exception(name, message)),
            };
            let (state, ticket, ws_realm) = {
                let ws = s.websockets.sockets.get(&id)?;
                (ws.ready_state, ws.ticket, ws.realm)
            };
            if state == 0 {
                if let Some(ws) = s.websockets.sockets.get_mut(&id) {
                    ws.ready_state = 2;
                    ws.closed_enqueued = true;
                    ws.queue.clear();
                    ws.queue.push_back(Queued::Error);
                    ws.queue.push_back(Queued::Closed {
                        was_clean: false,
                        code: 1006,
                        reason: String::new(),
                    });
                }
                s.websockets.by_ticket.remove(&ticket);
                s.websockets.ready.retain(|&(_, h)| h != id);
                s.websockets.cancel_ticket(ticket);
                s.websockets.ready.push_back((ws_realm, id));
                s.websockets.ready.push_back((ws_realm, id));
            } else if state == 1 {
                if let Some(ws) = s.websockets.sockets.get_mut(&id) {
                    ws.ready_state = 2;
                }
                s.websockets.outbox.push(ResourceCommand {
                    ticket,
                    kind: abi::WS_CLOSE,
                    flags: if code.is_some() {
                        abi::WS_HAS_CODE_FLAG
                    } else {
                        0
                    },
                    timeout_ms: u64::from(code.unwrap_or(0)),
                    source: reason,
                    ..Default::default()
                });
            }
            Some(Return::Undefined)
        }
        _ => None,
    }
}

pub(crate) fn take_delivery(s: &mut Session, target: u64, realm: u32) -> Option<Delivery> {
    let (item, origin, ticket, binary_type) = {
        let ws = s.websockets.sockets.get_mut(&target)?;
        let item = ws.queue.pop_front()?;
        (item, ws.origin.clone(), ws.ticket, ws.binary_type)
    };
    let time_stamp = s
        .timelines
        .get(&realm)
        .and_then(|t| t.clock.read("now"))
        .unwrap_or(0.0);
    let (event_handle, brand, flags, bytes, objects) = match item {
        Queued::Open {
            protocol,
            extensions,
        } => {
            if let Some(ws) = s.websockets.sockets.get_mut(&target) {
                ws.ready_state = 1;
                ws.protocol = protocol;
                ws.extensions = extensions;
            }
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
                Vec::new(),
                Vec::new(),
            )
        }
        Queued::Text(payload) => {
            let brand = *s.plan.classes.get("MessageEvent")?;
            let mut ev = message_event(&"message".encode_utf16().collect::<Vec<_>>());
            if let Some(st) = pyv8c_web::runtime::events::state_mut(&mut ev) {
                st.time_stamp = time_stamp;
            }
            let handle = s.insert_owned(Cleanup::Message, ev);
            s.messages.event_meta.insert(
                handle,
                EventMeta {
                    origin: origin.encode_utf16().collect(),
                    last_event_id: Vec::new(),
                    source: 0,
                },
            );
            (handle, brand, Delivery::UTF8_TEXT, payload, Vec::new())
        }
        Queued::Binary(payload) => {
            let brand = *s.plan.classes.get("MessageEvent")?;
            let mut ev = message_event(&"message".encode_utf16().collect::<Vec<_>>());
            if let Some(st) = pyv8c_web::runtime::events::state_mut(&mut ev) {
                st.time_stamp = time_stamp;
            }
            let handle = s.insert_owned(Cleanup::Message, ev);
            s.messages.event_meta.insert(
                handle,
                EventMeta {
                    origin: origin.encode_utf16().collect(),
                    last_event_id: Vec::new(),
                    source: 0,
                },
            );
            match binary_type {
                BinaryType::ArrayBuffer => {
                    (handle, brand, Delivery::ARRAY_BUFFER, payload, Vec::new())
                }
                BinaryType::Blob => {
                    let blob = publish(s, Blob::from_bytes(payload, "").into_object())?;
                    (
                        handle,
                        brand,
                        Delivery::NATIVE_OBJECT,
                        Vec::new(),
                        vec![blob],
                    )
                }
            }
        }
        Queued::Error => {
            if let Some(ws) = s.websockets.sockets.get_mut(&target) {
                ws.ready_state = 3;
            }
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
                Vec::new(),
                Vec::new(),
            )
        }
        Queued::Closed {
            was_clean,
            code,
            reason,
        } => {
            if let Some(ws) = s.websockets.sockets.get_mut(&target) {
                ws.ready_state = 3;
            }
            s.websockets.by_ticket.remove(&ticket);
            let brand = *s.plan.classes.get("CloseEvent")?;
            let mut ev = close_event(
                &"close".encode_utf16().collect::<Vec<_>>(),
                false,
                false,
                false,
                CloseInfo {
                    was_clean,
                    code,
                    reason: reason.encode_utf16().collect(),
                },
            );
            pyv8c_web::runtime::events::set_time_stamp(&mut ev, time_stamp);
            (
                s.insert(ev),
                brand,
                Delivery::FAILED | Delivery::RELEASE_HOLD,
                Vec::new(),
                Vec::new(),
            )
        }
    };
    s.websockets.leases.insert(
        event_handle,
        Lease {
            _bytes: bytes,
            _objects: objects,
        },
    );
    let lease = s.websockets.leases.get(&event_handle)?;
    Some(Delivery {
        bytes: lease._bytes.as_ptr(),
        byte_count: lease._bytes.len(),
        flags,
        event: DataObject {
            handle: event_handle,
            brand,
        },
        objects: lease._objects.as_ptr(),
        object_count: lease._objects.len(),
        ports: std::ptr::null(),
        port_count: 0,
    })
}
