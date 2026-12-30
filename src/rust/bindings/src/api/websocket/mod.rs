//! Owner-local WebSocket state, validation, framing handoff, and task-queue delivery.
mod delivery;
use crate::api::messaging::{EventMeta, delivery::Delivery};
use crate::bridge::arguments::{Action, Arg, DataObject, Input, Inputs, Return, Session, publish};
use crate::bridge::commands::{Command, Op};
use crate::bridge::resources::Command as ResourceCommand;
use crate::resource_abi as abi;
use crate::runtime::objects::Cleanup;
pub(crate) use delivery::take_delivery;
use pyv8c_web::network::websocket::{
    MAX_MESSAGE_SIZE, MAX_PENDING_SENDS, clamp_u16, resolve_ws_url, validate_close_args,
    validate_protocols,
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
    Message {
        binary: bool,
        body: abi::Buffer,
    },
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
    pending_bytes: usize,
    pending_frames: usize,
    discarded_after_close: usize,
    protocol: String,
    extensions: String,
    binary_type: BinaryType,
    closed_enqueued: bool,
}

struct Lease {
    _bytes: abi::Buffer,
    _objects: Vec<DataObject>,
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) outbox: Vec<ResourceCommand>,
    sockets: HashMap<u64, Socket>,
    by_ticket: HashMap<u64, u64>,
    ready: HashMap<u32, VecDeque<(u64, Queued)>>,
    leases: HashMap<u64, Lease>,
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
                pending_bytes: 0,
                pending_frames: 0,
                discarded_after_close: 0,
                protocol: String::new(),
                extensions: String::new(),
                binary_type: BinaryType::Blob,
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
        ("bufferedAmount", Action::Get, []) => {
            let ws = s.websockets.sockets.get(&id)?;
            Some(Return::Number(
                ws.pending_bytes.saturating_add(ws.discarded_after_close) as f64,
            ))
        }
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
        ("send", Action::Method, args) => send(s, id, args),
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
            let ws = s.websockets.sockets.get_mut(&id)?;
            let ticket = ws.ticket;
            if ws.ready_state == 0 {
                s.websockets.fail(id);
            } else if ws.ready_state == 1 {
                ws.ready_state = 2;
                if ws.closed_enqueued {
                    return Some(Return::Undefined);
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

fn send(s: &mut Session, id: u64, args: &[Arg<'_>]) -> Option<Return> {
    let ws = s.websockets.sockets.get_mut(&id)?;
    if ws.ready_state == 0 {
        return Some(Return::Exception(
            "InvalidStateError",
            "Failed to execute 'send' on 'WebSocket': Still in CONNECTING state.",
        ));
    }
    // Only snapshot accepted payloads. Bound the owner outbox too: a single
    // JS turn can send many frames before the transport gets to run.
    let discarding = ws.ready_state >= 2 || ws.closed_enqueued;
    let remaining = MAX_MESSAGE_SIZE.saturating_sub(ws.pending_bytes);
    if !discarding && ws.pending_frames >= MAX_PENDING_SENDS {
        s.websockets.fail(id);
        return Some(Return::Undefined);
    }
    let (len, payload) = match args {
        [Arg::Enum(0), Arg::Text(units)] if !discarding && units.len() <= remaining / 3 => {
            // UTF-8 needs at most three bytes per UTF-16 unit. Encode once
            // on the common path; near the limit count before allocating.
            let bytes = String::from_utf16_lossy(units).into_bytes();
            (bytes.len(), Some((false, Blob::from_bytes(bytes, ""))))
        }
        [Arg::Enum(0), Arg::Text(units)] => {
            let len = char::decode_utf16(units.iter().copied())
                .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER).len_utf8())
                .sum();
            let body = (!discarding && len <= remaining).then(|| {
                (
                    false,
                    Blob::from_bytes(String::from_utf16_lossy(units).into_bytes(), ""),
                )
            });
            (len, body)
        }
        [Arg::Enum(1), Arg::Handle(blob_id)] => {
            let blob = Blob::get(s.objects.get(blob_id)?)?;
            let len = blob.bytes().len();
            (
                len,
                (!discarding && len <= remaining).then(|| (true, blob.clone())),
            )
        }
        [Arg::Enum(2 | 3), Arg::Bytes(bytes)] => {
            let len = bytes.len();
            (
                len,
                (!discarding && len <= remaining)
                    .then(|| (true, Blob::from_bytes(bytes.to_vec(), ""))),
            )
        }
        _ => return None,
    };
    let Some((binary, blob)) = payload else {
        if discarding {
            ws.discarded_after_close = ws.discarded_after_close.saturating_add(len);
        } else {
            s.websockets.fail(id);
        }
        return Some(Return::Undefined);
    };
    ws.pending_frames += 1;
    ws.pending_bytes += len;
    s.websockets.outbox.push(ResourceCommand {
        ticket: ws.ticket,
        kind: abi::WS_SEND,
        flags: if binary { abi::WS_BINARY_FLAG } else { 0 },
        body: Some(blob),
        ..Default::default()
    });
    Some(Return::Undefined)
}
