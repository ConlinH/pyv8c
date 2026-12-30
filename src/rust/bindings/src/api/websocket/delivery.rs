//! Per-Realm FIFO and engine delivery leases.
use super::*;
impl State {
    pub(crate) fn is_socket(&self, handle: u64) -> bool {
        self.sockets.contains_key(&handle)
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
        // The same ticket can own many sends. Drop the entire unsent batch.
        let mut local = false;
        self.outbox.retain(|cmd| {
            if cmd.ticket != ticket {
                return true;
            }
            local |= cmd.kind == abi::WS_CONNECT;
            false
        });
        if !local {
            self.outbox.push(ResourceCommand::cancel(ticket));
        }
    }

    pub(super) fn fail(&mut self, handle: u64) {
        let Some(ws) = self.sockets.get_mut(&handle) else {
            return;
        };
        if ws.closed_enqueued {
            return;
        }
        ws.ready_state = 2;
        ws.closed_enqueued = true;
        let ticket = ws.ticket;
        let queue = self.ready.entry(ws.realm).or_default();
        queue.retain(|(h, _)| *h != handle);
        queue.push_back((handle, Queued::Error));
        queue.push_back((
            handle,
            Queued::Closed {
                was_clean: false,
                code: 1006,
                reason: String::new(),
            },
        ));
        self.by_ticket.remove(&ticket);
        self.cancel_ticket(ticket);
    }

    pub(crate) fn release(&mut self, handle: u64) {
        let Some(ws) = self.sockets.remove(&handle) else {
            return;
        };
        self.by_ticket.remove(&ws.ticket);
        if let Some(queue) = self.ready.get_mut(&ws.realm) {
            queue.retain(|(h, _)| *h != handle);
        }
        if !ws.closed_enqueued && ws.ready_state < 3 {
            self.cancel_ticket(ws.ticket);
        }
    }

    pub(crate) fn retire_realm(&mut self, realm: u32) {
        self.ready.remove(&realm);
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
        let item = match response.kind {
            abi::WS_OPEN => {
                let Some(protocol) = (unsafe { response.url.text() }).map(str::to_owned) else {
                    return false;
                };
                let Some(extensions) = (unsafe { response.status_text.text() }).map(str::to_owned)
                else {
                    return false;
                };
                Queued::Open {
                    protocol,
                    extensions,
                }
            }
            abi::WS_TEXT | abi::WS_BINARY => Queued::Message {
                binary: response.kind == abi::WS_BINARY,
                body: std::mem::take(&mut response.body),
            },
            abi::WS_SENT => {
                let Some(sent) =
                    (unsafe { response.status_text.text() }).and_then(|s| s.parse::<usize>().ok())
                else {
                    return false;
                };
                ws.pending_bytes = ws.pending_bytes.saturating_sub(sent);
                ws.pending_frames = ws.pending_frames.saturating_sub(1);
                return true;
            }
            abi::WS_ERROR => Queued::Error,
            abi::WS_CLOSED => {
                let Some(reason) = (unsafe { response.status_text.text() }).map(str::to_owned)
                else {
                    return false;
                };
                let code = u16::try_from(response.status).unwrap_or(1006);
                let was_clean = response.redirected != 0;
                ws.closed_enqueued = true;
                self.by_ticket.remove(&ticket);
                Queued::Closed {
                    was_clean,
                    code,
                    reason,
                }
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
    let queue = s.websockets.ready.get_mut(&realm)?;
    if queue.front()?.0 != target {
        return None;
    }
    let (_, item) = queue.pop_front()?;
    let ws = s.websockets.sockets.get_mut(&target)?;
    let time_stamp = s
        .timelines
        .get(&realm)
        .and_then(|t| t.clock.read("now"))
        .unwrap_or(0.0);
    let (event_handle, brand, flags, bytes, objects) = match item {
        Queued::Message { binary, body } => {
            let brand = *s.plan.classes.get("MessageEvent")?;
            let mut ev = message_event(&"message".encode_utf16().collect::<Vec<_>>());
            pyv8c_web::runtime::events::set_time_stamp(&mut ev, time_stamp);
            let origin = ws.origin.encode_utf16().collect();
            let binary_type = ws.binary_type;
            let handle = s.insert_owned(Cleanup::Message, ev);
            s.messages.event_meta.insert(
                handle,
                EventMeta {
                    origin,
                    last_event_id: Vec::new(),
                    source: 0,
                },
            );
            if binary && binary_type == BinaryType::Blob {
                let blob = publish(s, Blob::from_shared(body).into_object())?;
                (
                    handle,
                    brand,
                    Delivery::NATIVE_OBJECT,
                    abi::Buffer::default(),
                    vec![blob],
                )
            } else {
                let flag = if binary {
                    Delivery::ARRAY_BUFFER
                } else {
                    Delivery::UTF8_TEXT
                };
                (handle, brand, flag, body, Vec::new())
            }
        }
        item @ (Queued::Open { .. } | Queued::Error) => {
            let name = if let Queued::Open {
                protocol,
                extensions,
            } = item
            {
                ws.ready_state = 1;
                ws.protocol = protocol;
                ws.extensions = extensions;
                "open"
            } else {
                ws.ready_state = 3;
                "error"
            };
            let brand = *s.plan.classes.get("Event")?;
            let mut ev = make_event(
                &name.encode_utf16().collect::<Vec<_>>(),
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
                Vec::new(),
            )
        }
        Queued::Closed {
            was_clean,
            code,
            reason,
        } => {
            ws.ready_state = 3;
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
                abi::Buffer::default(),
                Vec::new(),
            )
        }
    };
    // Keep only actual backing allocations alive until bindings_finish_message.
    let data = bytes.as_ref().as_ptr();
    let byte_count = bytes.as_ref().len();
    let object_count = objects.len();
    let object_data = objects.as_ptr();
    if byte_count != 0 || object_count != 0 {
        s.websockets.leases.insert(
            event_handle,
            Lease {
                _bytes: bytes,
                _objects: objects,
            },
        );
    }
    Some(Delivery {
        bytes: data,
        byte_count,
        flags,
        event: DataObject {
            handle: event_handle,
            brand,
        },
        objects: object_data,
        object_count,
        ports: std::ptr::null(),
        port_count: 0,
    })
}
