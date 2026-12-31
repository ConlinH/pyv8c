//! ReadableStream, Default/BYOB Readers, Default/Byte Controllers, BYOBRequest,
//! AsyncIterator (`values()`), and `tee()` (default and byte streams).
use super::{
    StreamObjKind, add_callback, add_reaction, insert_stream_obj, is_js_callable, new_type_error,
};
use crate::bridge::script_ops::{ABSENT, JsType, ScriptCtx, ScriptEngine, ViewKind};
use crate::runtime::session::Session;
use std::collections::VecDeque;
use std::rc::Rc;

pub(crate) type PullHook = Rc<dyn Fn(&mut Session, &mut ScriptCtx, u64)>;
pub(crate) type CancelHook = Rc<dyn Fn(&mut Session, &mut ScriptCtx, u64, u64) -> Option<u64>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReadableStatus {
    Readable,
    Closed,
    Errored,
}

pub(crate) struct QueueItem {
    pub(crate) val: u64,
    pub(crate) bytes: Vec<u8>,
    pub(crate) size: f64,
}

pub(crate) struct PendingRead {
    pub(crate) resolver_id: u64,
}

pub(crate) struct PullInto {
    pub(crate) view_val: u64,
    pub(crate) view_kind: ViewKind,
    pub(crate) element_size: usize,
    pub(crate) byte_len: usize,
    pub(crate) bytes_filled: usize,
    pub(crate) min_fill: usize,
    pub(crate) resolver_id: u64,
}

pub(crate) struct ByobRequestState {
    pub(crate) stream_id: u64,
    pub(crate) view_val: u64,
    pub(crate) active: bool,
}

pub(crate) struct ReadableState {
    pub(crate) realm: u32,
    pub(crate) status: ReadableStatus,
    pub(crate) is_byte: bool,
    pub(crate) disturbed: bool,
    pub(crate) close_requested: bool,
    pub(crate) pulling: bool,
    pub(crate) pull_again: bool,
    pub(crate) started: bool,
    pub(crate) queue: VecDeque<QueueItem>,
    pub(crate) queue_total_size: f64,
    pub(crate) high_water_mark: f64,
    #[allow(dead_code)]
    pub(crate) ctrl_id: u64,
    pub(crate) ctrl_val: u64,
    pub(crate) reader_id: Option<u64>,
    pub(crate) reader_is_byob: bool,
    pub(crate) closed_promise: u64,
    pub(crate) closed_resolver: u64,
    pub(crate) stored_error: u64,
    pub(crate) pull_fn: u64,
    pub(crate) cancel_fn: u64,
    pub(crate) size_fn: u64,
    pub(crate) source_val: u64,
    pub(crate) pending_reads: VecDeque<PendingRead>,
    pub(crate) pending_pull_intos: VecDeque<PullInto>,
    pub(crate) active_byob_req_id: Option<u64>,
    pub(crate) active_byob_req_val: u64,
    pub(crate) on_pull: Option<PullHook>,
    pub(crate) on_cancel: Option<CancelHook>,
}

impl ReadableState {
    pub(crate) fn locked(&self) -> bool {
        self.reader_id.is_some()
    }

    pub(crate) fn desired_size(&self) -> Option<f64> {
        match self.status {
            ReadableStatus::Errored => None,
            ReadableStatus::Closed => Some(0.0),
            ReadableStatus::Readable => Some(self.high_water_mark - self.queue_total_size),
        }
    }

    pub(crate) fn drop_values(self, realm: u32, script: &mut ScriptEngine) {
        for item in self.queue {
            script.queue_drop(realm, item.val);
        }
        script.queue_drop(realm, self.ctrl_val);
        script.queue_drop(realm, self.closed_promise);
        script.queue_drop(realm, self.closed_resolver);
        script.queue_drop(realm, self.stored_error);
        script.queue_drop(realm, self.pull_fn);
        script.queue_drop(realm, self.cancel_fn);
        script.queue_drop(realm, self.size_fn);
        script.queue_drop(realm, self.source_val);
        script.queue_drop(realm, self.active_byob_req_val);
        for r in self.pending_reads {
            script.queue_drop(realm, r.resolver_id);
        }
        for p in self.pending_pull_intos {
            script.queue_drop(realm, p.view_val);
            script.queue_drop(realm, p.resolver_id);
        }
    }
}

/// Create a Rust-backed ReadableStream (used by TransformStream, tee, Blob.stream,
/// TextEncoderStream, TextDecoderStream, CompressionStream, DecompressionStream).
#[allow(clippy::too_many_arguments)]
pub(crate) fn create_internal(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    realm: u32,
    is_byte: bool,
    high_water_mark: f64,
    size_fn: u64,
    on_pull: Option<PullHook>,
    on_cancel: Option<CancelHook>,
) -> (u64, u64) {
    let (stream_id, stream_brand) =
        insert_stream_obj(session, realm, "ReadableStream", StreamObjKind::Readable);
    let ctrl_iface = if is_byte {
        "ReadableByteStreamController"
    } else {
        "ReadableStreamDefaultController"
    };
    let ctrl_kind = if is_byte {
        StreamObjKind::ByteController
    } else {
        StreamObjKind::DefaultController
    };
    let (ctrl_id, ctrl_brand) = insert_stream_obj(session, realm, ctrl_iface, ctrl_kind);
    let stream_val = session.allocate_id();
    let ctrl_val = session.allocate_id();
    ctx.wrap_native(stream_val, stream_id, stream_brand);
    ctx.wrap_native(ctrl_val, ctrl_id, ctrl_brand);
    let state = ReadableState {
        realm,
        status: ReadableStatus::Readable,
        is_byte,
        disturbed: false,
        close_requested: false,
        pulling: false,
        pull_again: false,
        started: true,
        queue: VecDeque::new(),
        queue_total_size: 0.0,
        high_water_mark,
        ctrl_id,
        ctrl_val,
        reader_id: None,
        reader_is_byob: false,
        closed_promise: 0,
        closed_resolver: 0,
        stored_error: 0,
        pull_fn: 0,
        cancel_fn: 0,
        size_fn,
        source_val: 0,
        pending_reads: VecDeque::new(),
        pending_pull_intos: VecDeque::new(),
        active_byob_req_id: None,
        active_byob_req_val: 0,
        on_pull,
        on_cancel,
    };
    if is_byte {
        session.streams.byte_controllers.insert(ctrl_id, stream_id);
    } else {
        session
            .streams
            .default_controllers
            .insert(ctrl_id, stream_id);
    }
    session.streams.readables.insert(stream_id, state);
    (stream_id, stream_val)
}

pub(crate) fn close_stream(session: &mut Session, ctx: &mut ScriptCtx, stream_id: u64) {
    let Some(st) = session.streams.readables.get_mut(&stream_id) else {
        return;
    };
    if st.status != ReadableStatus::Readable {
        return;
    }
    st.close_requested = true;
    if !st.queue.is_empty() {
        return;
    }
    st.status = ReadableStatus::Closed;
    let closed_res = st.closed_resolver;
    let reads: Vec<PendingRead> = st.pending_reads.drain(..).collect();
    let has_pull_into = !st.pending_pull_intos.is_empty();
    let byob_req = st.active_byob_req_id.take();
    if let Some(req_id) = byob_req
        && !has_pull_into
        && let Some(r) = session.streams.byob_requests.get_mut(&req_id)
    {
        r.active = false;
    }
    for read in reads {
        let undef = session.allocate_id();
        let res = session.allocate_id();
        ctx.drop_later(undef);
        ctx.drop_later(res);
        ctx.new_undefined(undef);
        ctx.new_read_result(res, undef, true);
        ctx.resolve_promise(read.resolver_id, res);
        ctx.drop_later(read.resolver_id);
    }
    if !has_pull_into && closed_res != 0 {
        let undef = session.allocate_id();
        ctx.drop_later(undef);
        ctx.new_undefined(undef);
        ctx.resolve_promise(closed_res, undef);
    }
}

pub(crate) fn error_stream(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    stream_id: u64,
    err: u64,
) -> bool {
    let Some(st) = session.streams.readables.get_mut(&stream_id) else {
        return false;
    };
    if st.status != ReadableStatus::Readable {
        return false;
    }
    st.status = ReadableStatus::Errored;
    st.stored_error = err;
    ctx.keep(err);
    for item in st.queue.drain(..) {
        ctx.drop_later(item.val);
    }
    st.queue_total_size = 0.0;
    let closed_res = st.closed_resolver;
    let closed_prom = st.closed_promise;
    let reads: Vec<PendingRead> = st.pending_reads.drain(..).collect();
    let pull_intos: Vec<PullInto> = st.pending_pull_intos.drain(..).collect();
    if let Some(req_id) = st.active_byob_req_id.take()
        && let Some(r) = session.streams.byob_requests.get_mut(&req_id)
    {
        r.active = false;
    }
    if closed_res != 0 {
        ctx.reject_promise(closed_res, err);
        if closed_prom != 0 {
            ctx.mark_handled(closed_prom);
        }
    }
    for read in reads {
        ctx.reject_promise(read.resolver_id, err);
        ctx.drop_later(read.resolver_id);
    }
    for pi in pull_intos {
        ctx.reject_promise(pi.resolver_id, err);
        ctx.drop_later(pi.view_val);
        ctx.drop_later(pi.resolver_id);
    }
    true
}

pub(crate) fn enqueue_value(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    stream_id: u64,
    chunk: u64,
    size: f64,
) -> bool {
    let Some(st) = session.streams.readables.get_mut(&stream_id) else {
        return false;
    };
    if st.status != ReadableStatus::Readable || st.close_requested {
        return false;
    }
    if let Some(read) = st.pending_reads.pop_front() {
        let res = session.allocate_id();
        ctx.drop_later(res);
        ctx.new_read_result(res, chunk, false);
        ctx.resolve_promise(read.resolver_id, res);
        ctx.drop_later(read.resolver_id);
        return false;
    }
    ctx.keep(chunk);
    st.queue.push_back(QueueItem {
        val: chunk,
        bytes: Vec::new(),
        size,
    });
    st.queue_total_size += size;
    true
}

pub(crate) fn enqueue_bytes(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    stream_id: u64,
    mut bytes: Vec<u8>,
) {
    let Some(st) = session.streams.readables.get_mut(&stream_id) else {
        return;
    };
    if st.status != ReadableStatus::Readable || st.close_requested {
        return;
    }
    if let Some(read) = st.pending_reads.pop_front() {
        let u8_val = session.allocate_id();
        let res = session.allocate_id();
        ctx.drop_later(u8_val);
        ctx.drop_later(res);
        ctx.new_uint8_array(u8_val, bytes);
        ctx.new_read_result(res, u8_val, false);
        ctx.resolve_promise(read.resolver_id, res);
        ctx.drop_later(read.resolver_id);
        return;
    }
    if !st.pending_pull_intos.is_empty() && !bytes.is_empty() {
        let mut pi = st.pending_pull_intos.pop_front().unwrap();
        let rem = pi.byte_len.saturating_sub(pi.bytes_filled);
        let take = rem.min(bytes.len());
        let head = bytes.drain(..take).collect::<Vec<u8>>();
        let leftover = bytes;
        let offset = pi.bytes_filled as u64;
        pi.bytes_filled += take;
        if let Some(req_id) = st.active_byob_req_id.take()
            && let Some(r) = session.streams.byob_requests.get_mut(&req_id)
        {
            r.active = false;
        }
        let filled = pi.bytes_filled;
        let min_fill = pi.min_fill;
        let view_val = pi.view_val;
        let view_kind = pi.view_kind;
        let res_id = pi.resolver_id;
        let byte_len = pi.byte_len;
        let elem_size = pi.element_size;
        if !leftover.is_empty() {
            let sz = leftover.len() as f64;
            st.queue.push_back(QueueItem {
                val: 0,
                bytes: leftover,
                size: sz,
            });
            st.queue_total_size += sz;
        }
        if filled >= min_fill {
            let align = filled - (filled % elem_size);
            ctx.copy_to_view(
                view_val,
                offset,
                head,
                Box::new(move |s, c, fb| {
                    if !fb.ok() {
                        let e = new_type_error(s, c, "View is detached");
                        c.reject_promise(res_id, e);
                        c.drop_later(view_val);
                        c.drop_later(res_id);
                        return;
                    }
                    let out_v = c.realm;
                    let _ = out_v;
                    let dst = s.allocate_id();
                    let res = s.allocate_id();
                    c.drop_later(dst);
                    c.drop_later(res);
                    c.transfer_view(
                        view_val,
                        dst,
                        0,
                        align,
                        view_kind as u32,
                        None,
                        Box::new(move |s2, c2, fb2| {
                            if fb2.ok() {
                                c2.new_read_result(res, dst, false);
                                c2.resolve_promise(res_id, res);
                            } else {
                                let e = new_type_error(s2, c2, "Cannot transfer view");
                                c2.reject_promise(res_id, e);
                            }
                            c2.drop_later(view_val);
                            c2.drop_later(res_id);
                        }),
                    );
                }),
            );
        } else {
            // Put pullInto back until min_fill is satisfied or stream closes.
            st.pending_pull_intos.push_front(PullInto {
                view_val,
                view_kind,
                element_size: elem_size,
                byte_len,
                bytes_filled: filled,
                min_fill,
                resolver_id: res_id,
            });
            ctx.copy_to_view(view_val, offset, head, Box::new(|_, _, _| {}));
        }
        return;
    }
    if bytes.is_empty() {
        return;
    }
    let sz = bytes.len() as f64;
    st.queue.push_back(QueueItem {
        val: 0,
        bytes,
        size: sz,
    });
    st.queue_total_size += sz;
}

pub(crate) fn pull_if_needed(session: &mut Session, ctx: &mut ScriptCtx, stream_id: u64) {
    let Some(st) = session.streams.readables.get_mut(&stream_id) else {
        return;
    };
    if !st.started || st.status != ReadableStatus::Readable || st.close_requested {
        return;
    }
    let should = !st.pending_reads.is_empty()
        || !st.pending_pull_intos.is_empty()
        || st.desired_size().is_some_and(|d| d > 0.0);
    if !should {
        return;
    }
    if st.pulling {
        st.pull_again = true;
        return;
    }
    st.pulling = true;
    if let Some(hook) = st.on_pull.clone() {
        hook(session, ctx, stream_id);
        if let Some(st2) = session.streams.readables.get_mut(&stream_id) {
            st2.pulling = false;
            if st2.pull_again {
                st2.pull_again = false;
                pull_if_needed(session, ctx, stream_id);
            }
        }
        return;
    }
    let pull_fn = st.pull_fn;
    if pull_fn == 0 {
        st.pulling = false;
        return;
    }
    let source_val = st.source_val;
    let ctrl_val = st.ctrl_val;
    let realm = st.realm;
    let res_val = session.allocate_id();
    let prom_val = session.allocate_id();
    ctx.drop_later(res_val);
    ctx.drop_later(prom_val);
    ctx.call(
        pull_fn,
        source_val,
        res_val,
        vec![ctrl_val],
        Box::new(move |s, c, fb| {
            if !fb.ok() {
                error_stream(s, c, stream_id, res_val);
                return;
            }
            c.adopt_promise(prom_val, res_val);
            let ok_id = add_reaction(s, realm, move |s2, c2, _| {
                if let Some(st2) = s2.streams.readables.get_mut(&stream_id) {
                    st2.pulling = false;
                    let again = st2.pull_again;
                    st2.pull_again = false;
                    if again {
                        pull_if_needed(s2, c2, stream_id);
                    }
                }
            });
            let err_id = add_reaction(s, realm, move |s2, c2, err_val| {
                error_stream(s2, c2, stream_id, err_val);
            });
            c.then_promise(prom_val, ok_id, err_id, true);
        }),
    );
}

pub(crate) fn perform_cancel(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    stream_id: u64,
    reason_val: u64,
    out_prom: u64,
) {
    let Some(st) = session.streams.readables.get_mut(&stream_id) else {
        ctx.new_promise(out_prom, session.allocate_id());
        return;
    };
    st.disturbed = true;
    let (status, stored_error, closed_res, reads, pull_intos, on_cancel, cancel_fn, source_val) = {
        let Some(st) = session.streams.readables.get_mut(&stream_id) else {
            let res = session.allocate_id();
            ctx.drop_later(res);
            ctx.new_promise(out_prom, res);
            return;
        };
        st.disturbed = true;
        if st.status != ReadableStatus::Readable {
            (
                st.status,
                st.stored_error,
                0,
                Vec::new(),
                Vec::new(),
                None,
                0,
                0,
            )
        } else {
            st.status = ReadableStatus::Closed;
            for item in st.queue.drain(..) {
                ctx.drop_later(item.val);
            }
            st.queue_total_size = 0.0;
            let closed_res = st.closed_resolver;
            let reads: Vec<PendingRead> = st.pending_reads.drain(..).collect();
            let pull_intos: Vec<PullInto> = st.pending_pull_intos.drain(..).collect();
            let req_id = st.active_byob_req_id.take();
            let on_cancel = st.on_cancel.clone();
            let cancel_fn = st.cancel_fn;
            let source_val = st.source_val;
            if let Some(req_id) = req_id
                && let Some(r) = session.streams.byob_requests.get_mut(&req_id)
            {
                r.active = false;
            }
            (
                ReadableStatus::Readable,
                0,
                closed_res,
                reads,
                pull_intos,
                on_cancel,
                cancel_fn,
                source_val,
            )
        }
    };
    if status == ReadableStatus::Closed {
        let res = session.allocate_id();
        let undef = session.allocate_id();
        ctx.drop_later(res);
        ctx.drop_later(undef);
        ctx.new_undefined(undef);
        ctx.new_promise(out_prom, res);
        ctx.resolve_promise(res, undef);
        return;
    }
    if status == ReadableStatus::Errored {
        let res = session.allocate_id();
        ctx.drop_later(res);
        ctx.new_promise(out_prom, res);
        ctx.reject_promise(res, stored_error);
        return;
    }
    for read in reads {
        let undef = session.allocate_id();
        let res = session.allocate_id();
        ctx.drop_later(undef);
        ctx.drop_later(res);
        ctx.new_undefined(undef);
        ctx.new_read_result(res, undef, true);
        ctx.resolve_promise(read.resolver_id, res);
        ctx.drop_later(read.resolver_id);
    }
    for pi in pull_intos {
        let dst = session.allocate_id();
        let res = session.allocate_id();
        let view_val = pi.view_val;
        let view_kind = pi.view_kind;
        let res_id = pi.resolver_id;
        ctx.drop_later(dst);
        ctx.drop_later(res);
        ctx.transfer_view(
            view_val,
            dst,
            0,
            0,
            view_kind as u32,
            None,
            Box::new(move |_, c, fb| {
                if fb.ok() {
                    c.new_read_result(res, dst, true);
                    c.resolve_promise(res_id, res);
                }
                c.drop_later(view_val);
                c.drop_later(res_id);
            }),
        );
    }
    if closed_res != 0 {
        let undef = session.allocate_id();
        ctx.drop_later(undef);
        ctx.new_undefined(undef);
        ctx.resolve_promise(closed_res, undef);
    }
    if let Some(hook) = on_cancel {
        if let Some(p) = hook(session, ctx, stream_id, reason_val) {
            ctx.adopt_promise(out_prom, p);
        } else {
            let res = session.allocate_id();
            let undef = session.allocate_id();
            ctx.drop_later(res);
            ctx.drop_later(undef);
            ctx.new_undefined(undef);
            ctx.new_promise(out_prom, res);
            ctx.resolve_promise(res, undef);
        }
        return;
    }
    if cancel_fn == 0 {
        let res = session.allocate_id();
        let undef = session.allocate_id();
        ctx.drop_later(res);
        ctx.drop_later(undef);
        ctx.new_undefined(undef);
        ctx.new_promise(out_prom, res);
        ctx.resolve_promise(res, undef);
        return;
    }
    let realm = ctx.realm;
    let call_res = session.allocate_id();
    let resolver = session.allocate_id();
    ctx.drop_later(call_res);
    ctx.drop_later(resolver);
    ctx.new_promise(out_prom, resolver);
    ctx.call(
        cancel_fn,
        source_val,
        call_res,
        vec![reason_val],
        Box::new(move |s, c, fb| {
            if !fb.ok() {
                c.reject_promise(resolver, call_res);
                return;
            }
            let adopted = s.allocate_id();
            c.drop_later(adopted);
            c.adopt_promise(adopted, call_res);
            let ok = add_reaction(s, realm, move |s2, c2, _| {
                let u = s2.allocate_id();
                c2.drop_later(u);
                c2.new_undefined(u);
                c2.resolve_promise(resolver, u);
            });
            let err = add_reaction(s, realm, move |_, c2, e| {
                c2.reject_promise(resolver, e);
            });
            c.then_promise(adopted, ok, err, true);
        }),
    );
}

pub(crate) fn acquire_default_reader(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    stream_id: u64,
) -> Result<(u64, u32), &'static str> {
    let Some(st) = session.streams.readables.get_mut(&stream_id) else {
        return Err("Invalid ReadableStream");
    };
    if st.locked() {
        return Err("ReadableStream is locked");
    }
    let realm = st.realm;
    let (reader_id, brand) = insert_stream_obj(
        session,
        realm,
        "ReadableStreamDefaultReader",
        StreamObjKind::DefaultReader,
    );
    attach_reader(session, ctx, stream_id, reader_id, false);
    session.streams.default_readers.insert(reader_id, stream_id);
    Ok((reader_id, brand))
}

pub(crate) fn acquire_byob_reader(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    stream_id: u64,
) -> Result<(u64, u32), &'static str> {
    let Some(st) = session.streams.readables.get_mut(&stream_id) else {
        return Err("Invalid ReadableStream");
    };
    if !st.is_byte {
        return Err("BYOB reader requires a byte ReadableStream");
    }
    if st.locked() {
        return Err("ReadableStream is locked");
    }
    let realm = st.realm;
    let (reader_id, brand) = insert_stream_obj(
        session,
        realm,
        "ReadableStreamBYOBReader",
        StreamObjKind::ByobReader,
    );
    attach_reader(session, ctx, stream_id, reader_id, true);
    session.streams.byob_readers.insert(reader_id, stream_id);
    Ok((reader_id, brand))
}

fn attach_reader(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    stream_id: u64,
    reader_id: u64,
    is_byob: bool,
) {
    let prom = session.allocate_id();
    let res = session.allocate_id();
    ctx.new_promise(prom, res);
    let Some(st) = session.streams.readables.get_mut(&stream_id) else {
        return;
    };
    st.reader_id = Some(reader_id);
    st.reader_is_byob = is_byob;
    st.closed_promise = prom;
    st.closed_resolver = res;
    match st.status {
        ReadableStatus::Closed => {
            let undef = session.allocate_id();
            ctx.drop_later(undef);
            ctx.new_undefined(undef);
            ctx.resolve_promise(res, undef);
        }
        ReadableStatus::Errored => {
            let err = st.stored_error;
            ctx.reject_promise(res, err);
            ctx.mark_handled(prom);
        }
        ReadableStatus::Readable => {}
    }
}

pub(crate) fn release_reader_lock(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    stream_id: u64,
    reader_id: u64,
) {
    let Some(st) = session.streams.readables.get_mut(&stream_id) else {
        return;
    };
    if st.reader_id != Some(reader_id) {
        return;
    }
    let is_readable = st.status == ReadableStatus::Readable;
    let old_prom = st.closed_promise;
    let old_res = st.closed_resolver;
    let reads: Vec<PendingRead> = st.pending_reads.drain(..).collect();
    let pull_intos: Vec<PullInto> = st.pending_pull_intos.drain(..).collect();
    st.reader_id = None;
    st.reader_is_byob = false;
    if is_readable && old_res != 0 {
        let err = new_type_error(session, ctx, "Reader lock was released");
        ctx.drop_later(err);
        ctx.reject_promise(old_res, err);
        if old_prom != 0 {
            ctx.mark_handled(old_prom);
        }
    } else if !is_readable {
        let new_prom = session.allocate_id();
        let new_res = session.allocate_id();
        let err = new_type_error(session, ctx, "Reader lock was released");
        ctx.drop_later(err);
        ctx.new_promise(new_prom, new_res);
        ctx.reject_promise(new_res, err);
        ctx.mark_handled(new_prom);
        ctx.drop_later(old_prom);
        ctx.drop_later(old_res);
        if let Some(st2) = session.streams.readables.get_mut(&stream_id) {
            st2.closed_promise = new_prom;
            st2.closed_resolver = new_res;
        }
    }
    for read in reads {
        let err = new_type_error(session, ctx, "Reader lock was released");
        ctx.drop_later(err);
        ctx.reject_promise(read.resolver_id, err);
        ctx.drop_later(read.resolver_id);
    }
    for pi in pull_intos {
        let err = new_type_error(session, ctx, "Reader lock was released");
        ctx.drop_later(err);
        ctx.reject_promise(pi.resolver_id, err);
        ctx.drop_later(pi.view_val);
        ctx.drop_later(pi.resolver_id);
    }
}

pub(crate) fn read_default(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    stream_id: u64,
    out_prom: u64,
) {
    let Some(st) = session.streams.readables.get_mut(&stream_id) else {
        let err = new_type_error(session, ctx, "Stream is gone");
        let res = session.allocate_id();
        ctx.drop_later(err);
        ctx.drop_later(res);
        ctx.new_promise(out_prom, res);
        ctx.reject_promise(res, err);
        return;
    };
    st.disturbed = true;
    if let Some(item) = st.queue.pop_front() {
        st.queue_total_size = (st.queue_total_size - item.size).max(0.0);
        let is_byte = st.is_byte;
        let should_close = st.close_requested && st.queue.is_empty();
        let val = if is_byte {
            let u8_val = session.allocate_id();
            ctx.new_uint8_array(u8_val, item.bytes);
            ctx.drop_later(u8_val);
            u8_val
        } else {
            ctx.drop_later(item.val);
            item.val
        };
        let res_obj = session.allocate_id();
        let res = session.allocate_id();
        ctx.drop_later(res_obj);
        ctx.drop_later(res);
        ctx.new_read_result(res_obj, val, false);
        ctx.new_promise(out_prom, res);
        ctx.resolve_promise(res, res_obj);
        if should_close {
            close_stream(session, ctx, stream_id);
        } else {
            pull_if_needed(session, ctx, stream_id);
        }
        return;
    }
    match st.status {
        ReadableStatus::Closed => {
            let undef = session.allocate_id();
            let res_obj = session.allocate_id();
            let res = session.allocate_id();
            ctx.drop_later(undef);
            ctx.drop_later(res_obj);
            ctx.drop_later(res);
            ctx.new_undefined(undef);
            ctx.new_read_result(res_obj, undef, true);
            ctx.new_promise(out_prom, res);
            ctx.resolve_promise(res, res_obj);
        }
        ReadableStatus::Errored => {
            let err = st.stored_error;
            let res = session.allocate_id();
            ctx.drop_later(res);
            ctx.new_promise(out_prom, res);
            ctx.reject_promise(res, err);
        }
        ReadableStatus::Readable => {
            let resolver = session.allocate_id();
            ctx.new_promise(out_prom, resolver);
            if let Some(st2) = session.streams.readables.get_mut(&stream_id) {
                st2.pending_reads.push_back(PendingRead {
                    resolver_id: resolver,
                });
            }
            pull_if_needed(session, ctx, stream_id);
        }
    }
}

pub(crate) fn read_byob(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    stream_id: u64,
    view_val: u64,
    min_opt: Option<u64>,
    out_prom: u64,
) {
    let resolver = session.allocate_id();
    ctx.new_promise(out_prom, resolver);
    ctx.inspect(
        view_val,
        ABSENT,
        Box::new(move |s, c, fb| {
            if fb.js_type != JsType::View {
                let e = new_type_error(s, c, "BYOB read requires an ArrayBufferView");
                c.drop_later(e);
                c.reject_promise(resolver, e);
                return;
            }
            if fb.detached() || fb.byte_len == 0 {
                let e = new_type_error(s, c, "BYOB view must be non-empty and not detached");
                c.drop_later(e);
                c.reject_promise(resolver, e);
                return;
            }
            let view_kind = ViewKind::from_u32(fb.view_kind);
            let elem_size = view_kind.element_size();
            let elem_count = fb.byte_len / elem_size;
            let min = min_opt.unwrap_or(1);
            if min == 0 || min as usize > elem_count {
                let e = s.allocate_id();
                c.drop_later(e);
                c.new_range_error(e, "BYOB read min is out of range");
                c.reject_promise(resolver, e);
                return;
            }
            let min_fill = (min as usize) * elem_size;
            let byte_len = fb.byte_len;
            let Some(st) = s.streams.readables.get_mut(&stream_id) else {
                let e = new_type_error(s, c, "Stream is gone");
                c.drop_later(e);
                c.reject_promise(resolver, e);
                return;
            };
            st.disturbed = true;
            if st.status == ReadableStatus::Errored {
                let err = st.stored_error;
                c.reject_promise(resolver, err);
                return;
            }
            if !st.queue.is_empty() {
                let mut gathered = Vec::new();
                while gathered.len() < byte_len && !st.queue.is_empty() {
                    let front = st.queue.front_mut().unwrap();
                    let need = byte_len - gathered.len();
                    if front.bytes.len() <= need {
                        let item = st.queue.pop_front().unwrap();
                        st.queue_total_size = (st.queue_total_size - item.size).max(0.0);
                        gathered.extend_from_slice(&item.bytes);
                    } else {
                        gathered.extend_from_slice(&front.bytes[..need]);
                        front.bytes.drain(..need);
                        front.size = front.bytes.len() as f64;
                        st.queue_total_size = (st.queue_total_size - need as f64).max(0.0);
                    }
                }
                let aligned = gathered.len() - (gathered.len() % elem_size);
                if aligned < gathered.len() {
                    let rem = gathered.split_off(aligned);
                    let rsz = rem.len() as f64;
                    st.queue.push_front(QueueItem {
                        val: 0,
                        bytes: rem,
                        size: rsz,
                    });
                    st.queue_total_size += rsz;
                }
                let should_close = st.close_requested && st.queue.is_empty();
                let dst = s.allocate_id();
                let res = s.allocate_id();
                c.drop_later(dst);
                c.drop_later(res);
                c.transfer_view(
                    view_val,
                    dst,
                    0,
                    aligned,
                    view_kind as u32,
                    Some(gathered),
                    Box::new(move |s2, c2, fb2| {
                        if fb2.ok() {
                            c2.new_read_result(res, dst, false);
                            c2.resolve_promise(resolver, res);
                        } else {
                            let e = new_type_error(s2, c2, "Cannot transfer BYOB view");
                            c2.drop_later(e);
                            c2.reject_promise(resolver, e);
                        }
                        if should_close {
                            close_stream(s2, c2, stream_id);
                        } else {
                            pull_if_needed(s2, c2, stream_id);
                        }
                    }),
                );
                return;
            }
            if st.status == ReadableStatus::Closed {
                let dst = s.allocate_id();
                let res = s.allocate_id();
                c.drop_later(dst);
                c.drop_later(res);
                c.transfer_view(
                    view_val,
                    dst,
                    0,
                    0,
                    view_kind as u32,
                    None,
                    Box::new(move |_, c2, fb2| {
                        if fb2.ok() {
                            c2.new_read_result(res, dst, true);
                            c2.resolve_promise(resolver, res);
                        }
                    }),
                );
                return;
            }
            c.keep(view_val);
            st.pending_pull_intos.push_back(PullInto {
                view_val,
                view_kind,
                element_size: elem_size,
                byte_len,
                bytes_filled: 0,
                min_fill,
                resolver_id: resolver,
            });
            pull_if_needed(s, c, stream_id);
        }),
    );
}

pub(crate) fn enter(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    owner: &str,
    member: &str,
    _is_construct: bool,
    receiver: u64,
    args: &[u64],
) -> bool {
    match (owner, member) {
        ("ReadableStream", "constructor") => {
            construct_readable(session, ctx, args);
            true
        }
        ("ReadableStream", "locked") => {
            let locked = session
                .streams
                .readables
                .get(&receiver)
                .is_some_and(|s| s.locked());
            let v = session.allocate_id();
            ctx.drop_later(v);
            ctx.new_bool(v, locked);
            ctx.ret_val(v);
            true
        }
        ("ReadableStream", "cancel") => {
            if session
                .streams
                .readables
                .get(&receiver)
                .is_some_and(|s| s.locked())
            {
                ctx.throw_type_error("Cannot cancel a locked stream");
                return true;
            }
            let reason = if let Some(&a) = args.first() {
                a
            } else {
                let u = session.allocate_id();
                ctx.drop_later(u);
                ctx.new_undefined(u);
                u
            };
            let prom = session.allocate_id();
            ctx.drop_later(prom);
            perform_cancel(session, ctx, receiver, reason, prom);
            ctx.ret_val(prom);
            true
        }
        ("ReadableStream", "getReader") => {
            let Some(&opt) = args.first() else {
                match acquire_default_reader(session, ctx, receiver) {
                    Ok((id, brand)) => {
                        let v = session.allocate_id();
                        ctx.drop_later(v);
                        ctx.wrap_native(v, id, brand);
                        ctx.ret_val(v);
                    }
                    Err(msg) => ctx.throw_type_error(msg),
                }
                return true;
            };
            let mode_val = session.allocate_id();
            ctx.drop_later(mode_val);
            ctx.get_prop(
                opt,
                mode_val,
                "mode",
                Box::new(move |s, c, fb| {
                    if !fb.ok() {
                        c.throw_val(mode_val);
                        return;
                    }
                    if fb.js_type == JsType::Undefined {
                        match acquire_default_reader(s, c, receiver) {
                            Ok((id, brand)) => {
                                let v = s.allocate_id();
                                c.drop_later(v);
                                c.wrap_native(v, id, brand);
                                c.ret_val(v);
                            }
                            Err(msg) => c.throw_type_error(msg),
                        }
                        return;
                    }
                    let err_slot = s.allocate_id();
                    c.drop_later(err_slot);
                    c.to_string(
                        mode_val,
                        err_slot,
                        Box::new(move |s2, c2, fb2| {
                            if !fb2.ok() {
                                c2.throw_val(err_slot);
                                return;
                            }
                            let mode = String::from_utf16_lossy(fb2.utf16());
                            if mode != "byob" {
                                c2.throw_type_error("Invalid ReadableStream reader mode");
                                return;
                            }
                            match acquire_byob_reader(s2, c2, receiver) {
                                Ok((id, brand)) => {
                                    let v = s2.allocate_id();
                                    c2.drop_later(v);
                                    c2.wrap_native(v, id, brand);
                                    c2.ret_val(v);
                                }
                                Err(msg) => c2.throw_type_error(msg),
                            }
                        }),
                    );
                }),
            );
            true
        }
        ("ReadableStream", "values") => {
            let opt = args.first().copied();
            if let Some(opt_val) = opt {
                let pc_val = session.allocate_id();
                ctx.drop_later(pc_val);
                ctx.get_prop(
                    opt_val,
                    pc_val,
                    "preventCancel",
                    Box::new(move |_s, c, fb| {
                        if !fb.ok() {
                            c.throw_val(pc_val);
                            return;
                        }
                        c.to_boolean(
                            pc_val,
                            Box::new(move |s2, c2, fb2| {
                                create_async_iterator(s2, c2, receiver, fb2.flag_bool());
                            }),
                        );
                    }),
                );
            } else {
                create_async_iterator(session, ctx, receiver, false);
            }
            true
        }
        ("ReadableStream", "tee") => {
            perform_tee(session, ctx, receiver);
            true
        }
        // ReadableStreamDefaultReader
        ("ReadableStreamDefaultReader", "constructor") => {
            let Some(&stream_arg) = args.first() else {
                ctx.throw_type_error("Missing stream argument");
                return true;
            };
            let rs_brand = *session.plan.classes.get("ReadableStream").unwrap_or(&0);
            ctx.inspect(
                stream_arg,
                rs_brand,
                Box::new(move |s, c, fb| {
                    if !fb.ok() {
                        c.throw_type_error("Expected a ReadableStream");
                        return;
                    }
                    match acquire_default_reader(s, c, fb.id) {
                        Ok((id, brand)) => c.ret_bind(id, brand),
                        Err(msg) => c.throw_type_error(msg),
                    }
                }),
            );
            true
        }
        ("ReadableStreamDefaultReader" | "ReadableStreamBYOBReader", "closed") => {
            let sid = session
                .streams
                .default_readers
                .get(&receiver)
                .or_else(|| session.streams.byob_readers.get(&receiver))
                .copied();
            let Some(sid) = sid else {
                ctx.throw_type_error("Invalid reader");
                return true;
            };
            let Some(st) = session.streams.readables.get(&sid) else {
                ctx.throw_type_error("Stream is gone");
                return true;
            };
            ctx.ret_val(st.closed_promise);
            true
        }
        ("ReadableStreamDefaultReader" | "ReadableStreamBYOBReader", "cancel") => {
            let sid = session
                .streams
                .default_readers
                .get(&receiver)
                .or_else(|| session.streams.byob_readers.get(&receiver))
                .copied();
            let Some(sid) = sid else {
                ctx.throw_type_error("Reader is not locked to a stream");
                return true;
            };
            let attached = session
                .streams
                .readables
                .get(&sid)
                .is_some_and(|s| s.reader_id == Some(receiver));
            if !attached {
                ctx.throw_type_error("Reader lock was released");
                return true;
            }
            let reason = if let Some(&a) = args.first() {
                a
            } else {
                let u = session.allocate_id();
                ctx.drop_later(u);
                ctx.new_undefined(u);
                u
            };
            let prom = session.allocate_id();
            ctx.drop_later(prom);
            perform_cancel(session, ctx, sid, reason, prom);
            ctx.ret_val(prom);
            true
        }
        ("ReadableStreamDefaultReader", "read") => {
            let Some(&sid) = session.streams.default_readers.get(&receiver) else {
                ctx.throw_type_error("Invalid reader");
                return true;
            };
            let attached = session
                .streams
                .readables
                .get(&sid)
                .is_some_and(|s| s.reader_id == Some(receiver));
            if !attached {
                ctx.throw_type_error("Reader lock was released");
                return true;
            }
            let prom = session.allocate_id();
            ctx.drop_later(prom);
            read_default(session, ctx, sid, prom);
            ctx.ret_val(prom);
            true
        }
        ("ReadableStreamDefaultReader" | "ReadableStreamBYOBReader", "releaseLock") => {
            let sid = session
                .streams
                .default_readers
                .get(&receiver)
                .or_else(|| session.streams.byob_readers.get(&receiver))
                .copied();
            if let Some(sid) = sid {
                release_reader_lock(session, ctx, sid, receiver);
            }
            ctx.done();
            true
        }
        // ReadableStreamBYOBReader
        ("ReadableStreamBYOBReader", "constructor") => {
            let Some(&stream_arg) = args.first() else {
                ctx.throw_type_error("Missing stream argument");
                return true;
            };
            let rs_brand = *session.plan.classes.get("ReadableStream").unwrap_or(&0);
            ctx.inspect(
                stream_arg,
                rs_brand,
                Box::new(move |s, c, fb| {
                    if !fb.ok() {
                        c.throw_type_error("Expected a ReadableStream");
                        return;
                    }
                    match acquire_byob_reader(s, c, fb.id) {
                        Ok((id, brand)) => c.ret_bind(id, brand),
                        Err(msg) => c.throw_type_error(msg),
                    }
                }),
            );
            true
        }
        ("ReadableStreamBYOBReader", "read") => {
            let Some(&sid) = session.streams.byob_readers.get(&receiver) else {
                ctx.throw_type_error("Invalid reader");
                return true;
            };
            let attached = session
                .streams
                .readables
                .get(&sid)
                .is_some_and(|s| s.reader_id == Some(receiver));
            if !attached {
                ctx.throw_type_error("Reader lock was released");
                return true;
            }
            let Some(&view_arg) = args.first() else {
                ctx.throw_type_error("Missing view argument");
                return true;
            };
            let opts = args.get(1).copied();
            let prom = session.allocate_id();
            ctx.drop_later(prom);
            if let Some(opt_val) = opts {
                let min_val = session.allocate_id();
                ctx.drop_later(min_val);
                ctx.get_prop(
                    opt_val,
                    min_val,
                    "min",
                    Box::new(move |s, c, fb| {
                        if !fb.ok() {
                            let res = s.allocate_id();
                            c.drop_later(res);
                            c.new_promise(prom, res);
                            c.reject_promise(res, min_val);
                            c.ret_val(prom);
                            return;
                        }
                        if fb.js_type == JsType::Undefined {
                            read_byob(s, c, sid, view_arg, None, prom);
                            c.ret_val(prom);
                            return;
                        }
                        let err_slot = s.allocate_id();
                        c.drop_later(err_slot);
                        c.to_number(
                            min_val,
                            err_slot,
                            Box::new(move |s2, c2, fb2| {
                                if !fb2.ok() || !fb2.number.is_finite() || fb2.number < 0.0 {
                                    let e = new_type_error(s2, c2, "Invalid min value");
                                    let res = s2.allocate_id();
                                    c2.drop_later(e);
                                    c2.drop_later(res);
                                    c2.new_promise(prom, res);
                                    c2.reject_promise(res, e);
                                    c2.ret_val(prom);
                                    return;
                                }
                                read_byob(
                                    s2,
                                    c2,
                                    sid,
                                    view_arg,
                                    Some(fb2.number.trunc() as u64),
                                    prom,
                                );
                                c2.ret_val(prom);
                            }),
                        );
                    }),
                );
            } else {
                read_byob(session, ctx, sid, view_arg, None, prom);
                ctx.ret_val(prom);
            }
            true
        }
        // Controllers
        ("ReadableStreamDefaultController" | "ReadableByteStreamController", "desiredSize") => {
            let sid = session
                .streams
                .default_controllers
                .get(&receiver)
                .or_else(|| session.streams.byte_controllers.get(&receiver))
                .copied();
            let desired = sid
                .and_then(|id| session.streams.readables.get(&id))
                .and_then(|s| s.desired_size());
            let v = session.allocate_id();
            ctx.drop_later(v);
            match desired {
                Some(n) => ctx.new_number(v, n),
                None => ctx.new_null(v),
            }
            ctx.ret_val(v);
            true
        }
        ("ReadableStreamDefaultController" | "ReadableByteStreamController", "close") => {
            let sid = session
                .streams
                .default_controllers
                .get(&receiver)
                .or_else(|| session.streams.byte_controllers.get(&receiver))
                .copied();
            let Some(sid) = sid else {
                ctx.throw_type_error("Invalid controller");
                return true;
            };
            let ok = session
                .streams
                .readables
                .get(&sid)
                .is_some_and(|s| s.status == ReadableStatus::Readable && !s.close_requested);
            if !ok {
                ctx.throw_type_error("Cannot close stream in current state");
                return true;
            }
            close_stream(session, ctx, sid);
            ctx.done();
            true
        }
        ("ReadableStreamDefaultController" | "ReadableByteStreamController", "error") => {
            let sid = session
                .streams
                .default_controllers
                .get(&receiver)
                .or_else(|| session.streams.byte_controllers.get(&receiver))
                .copied();
            if let Some(sid) = sid {
                let err = if let Some(&e) = args.first() {
                    e
                } else {
                    let u = session.allocate_id();
                    ctx.new_undefined(u);
                    u
                };
                error_stream(session, ctx, sid, err);
            }
            ctx.done();
            true
        }
        ("ReadableStreamDefaultController", "enqueue") => {
            let Some(&sid) = session.streams.default_controllers.get(&receiver) else {
                ctx.throw_type_error("Invalid controller");
                return true;
            };
            let (size_fn, has_reads) = {
                let Some(st) = session.streams.readables.get(&sid) else {
                    ctx.throw_type_error("Stream is gone");
                    return true;
                };
                if st.status != ReadableStatus::Readable || st.close_requested {
                    ctx.throw_type_error("Cannot enqueue into stream in current state");
                    return true;
                }
                (st.size_fn, !st.pending_reads.is_empty())
            };
            let chunk = if let Some(&c_arg) = args.first() {
                c_arg
            } else {
                let u = session.allocate_id();
                ctx.new_undefined(u);
                u
            };
            if size_fn == 0 || has_reads {
                enqueue_value(session, ctx, sid, chunk, 1.0);
                ctx.done();
                return true;
            }
            let res = session.allocate_id();
            let err_slot = session.allocate_id();
            ctx.drop_later(res);
            ctx.drop_later(err_slot);
            ctx.call(
                size_fn,
                0,
                res,
                vec![chunk],
                Box::new(move |s, c, fb| {
                    if !fb.ok() {
                        error_stream(s, c, sid, res);
                        c.throw_val(res);
                        return;
                    }
                    c.to_number(
                        res,
                        err_slot,
                        Box::new(move |s2, c2, fb2| {
                            if !fb2.ok() {
                                error_stream(s2, c2, sid, err_slot);
                                c2.throw_val(err_slot);
                                return;
                            }
                            let sz = fb2.number;
                            if !sz.is_finite() || sz < 0.0 {
                                let e = s2.allocate_id();
                                c2.new_range_error(
                                    e,
                                    "Chunk size must be a non-negative finite number",
                                );
                                error_stream(s2, c2, sid, e);
                                c2.throw_val(e);
                                return;
                            }
                            enqueue_value(s2, c2, sid, chunk, sz);
                            c2.done();
                        }),
                    );
                }),
            );
            true
        }
        ("ReadableByteStreamController", "byobRequest") => {
            let Some(&sid) = session.streams.byte_controllers.get(&receiver) else {
                ctx.throw_type_error("Invalid controller");
                return true;
            };
            let Some(st) = session.streams.readables.get_mut(&sid) else {
                let n = session.allocate_id();
                ctx.drop_later(n);
                ctx.new_null(n);
                ctx.ret_val(n);
                return true;
            };
            if st.pending_pull_intos.is_empty() {
                let n = session.allocate_id();
                ctx.drop_later(n);
                ctx.new_null(n);
                ctx.ret_val(n);
                return true;
            }
            if st.active_byob_req_id.is_some() && st.active_byob_req_val != 0 {
                ctx.ret_val(st.active_byob_req_val);
                return true;
            }
            let view_val = st.pending_pull_intos.front().unwrap().view_val;
            let realm = st.realm;
            let (req_id, brand) = insert_stream_obj(
                session,
                realm,
                "ReadableStreamBYOBRequest",
                StreamObjKind::ByobRequest,
            );
            let req_val = session.allocate_id();
            ctx.wrap_native(req_val, req_id, brand);
            session.script.add_ref(view_val);
            session.streams.byob_requests.insert(
                req_id,
                ByobRequestState {
                    stream_id: sid,
                    view_val,
                    active: true,
                },
            );
            if let Some(st2) = session.streams.readables.get_mut(&sid) {
                st2.active_byob_req_id = Some(req_id);
                st2.active_byob_req_val = req_val;
            }
            ctx.ret_val(req_val);
            true
        }
        ("ReadableByteStreamController", "enqueue") => {
            let Some(&sid) = session.streams.byte_controllers.get(&receiver) else {
                ctx.throw_type_error("Invalid controller");
                return true;
            };
            let Some(&chunk_arg) = args.first() else {
                ctx.throw_type_error("Missing chunk argument");
                return true;
            };
            ctx.read_bytes(
                chunk_arg,
                Box::new(move |s, c, fb| {
                    if !fb.ok() || fb.detached() {
                        c.throw_type_error(
                            "Byte stream chunk must be a non-detached ArrayBufferView",
                        );
                        return;
                    }
                    let bytes = fb.bytes().to_vec();
                    let view_kind = fb.view_kind;
                    let byte_len = bytes.len();
                    let dummy = s.allocate_id();
                    c.drop_later(dummy);
                    c.transfer_view(
                        chunk_arg,
                        dummy,
                        0,
                        byte_len,
                        view_kind,
                        None,
                        Box::new(move |s2, c2, _| {
                            enqueue_bytes(s2, c2, sid, bytes);
                            c2.done();
                        }),
                    );
                }),
            );
            true
        }
        ("ReadableStreamBYOBRequest", "view") => {
            let Some(req) = session.streams.byob_requests.get(&receiver) else {
                let n = session.allocate_id();
                ctx.drop_later(n);
                ctx.new_null(n);
                ctx.ret_val(n);
                return true;
            };
            if !req.active {
                let n = session.allocate_id();
                ctx.drop_later(n);
                ctx.new_null(n);
                ctx.ret_val(n);
                return true;
            }
            ctx.ret_val(req.view_val);
            true
        }
        ("ReadableStreamBYOBRequest", "respond") => {
            let Some(req) = session.streams.byob_requests.get_mut(&receiver) else {
                ctx.throw_type_error("Invalid BYOB request");
                return true;
            };
            if !req.active {
                ctx.throw_type_error("BYOB request is no longer active");
                return true;
            }
            let sid = req.stream_id;
            let Some(&n_arg) = args.first() else {
                ctx.throw_type_error("Missing bytesWritten argument");
                return true;
            };
            let err_slot = session.allocate_id();
            ctx.drop_later(err_slot);
            ctx.to_number(
                n_arg,
                err_slot,
                Box::new(move |s, c, fb| {
                    if !fb.ok() || !fb.number.is_finite() || fb.number < 0.0 {
                        c.throw_type_error("Invalid bytesWritten value");
                        return;
                    }
                    let written = fb.number.trunc() as usize;
                    let Some(st) = s.streams.readables.get_mut(&sid) else {
                        c.throw_type_error("Stream is gone");
                        return;
                    };
                    let Some(mut pi) = st.pending_pull_intos.pop_front() else {
                        c.throw_type_error("No pending BYOB read");
                        return;
                    };
                    if let Some(r) = s.streams.byob_requests.get_mut(&receiver) {
                        r.active = false;
                    }
                    st.active_byob_req_id = None;
                    st.active_byob_req_val = 0;
                    let is_closed = st.status == ReadableStatus::Closed;
                    if written == 0 && !is_closed {
                        st.pending_pull_intos.push_front(pi);
                        c.throw_type_error("bytesWritten cannot be 0 on an open stream");
                        return;
                    }
                    let total = pi.bytes_filled + written;
                    if total > pi.byte_len || !total.is_multiple_of(pi.element_size) {
                        st.pending_pull_intos.push_front(pi);
                        c.throw_range_error("bytesWritten exceeds view length");
                        return;
                    }
                    pi.bytes_filled = total;
                    let view_val = pi.view_val;
                    let view_kind = pi.view_kind;
                    let res_id = pi.resolver_id;
                    let dst = s.allocate_id();
                    let res = s.allocate_id();
                    c.drop_later(dst);
                    c.drop_later(res);
                    c.transfer_view(
                        view_val,
                        dst,
                        0,
                        total,
                        view_kind as u32,
                        None,
                        Box::new(move |s2, c2, fb2| {
                            if fb2.ok() {
                                c2.new_read_result(res, dst, is_closed && total == 0);
                                c2.resolve_promise(res_id, res);
                            } else {
                                let e = new_type_error(s2, c2, "Failed to transfer BYOB view");
                                c2.drop_later(e);
                                c2.reject_promise(res_id, e);
                            }
                            c2.drop_later(view_val);
                            c2.drop_later(res_id);
                            pull_if_needed(s2, c2, sid);
                            c2.done();
                        }),
                    );
                }),
            );
            true
        }
        ("ReadableStreamBYOBRequest", "respondWithNewView") => {
            let Some(req) = session.streams.byob_requests.get_mut(&receiver) else {
                ctx.throw_type_error("Invalid BYOB request");
                return true;
            };
            if !req.active {
                ctx.throw_type_error("BYOB request is no longer active");
                return true;
            }
            let sid = req.stream_id;
            let Some(&new_view) = args.first() else {
                ctx.throw_type_error("Missing view argument");
                return true;
            };
            ctx.inspect(
                new_view,
                ABSENT,
                Box::new(move |s, c, fb| {
                    if fb.js_type != JsType::View || fb.detached() {
                        c.throw_type_error("Expected a non-detached ArrayBufferView");
                        return;
                    }
                    let new_len = fb.byte_len;
                    let view_kind = ViewKind::from_u32(fb.view_kind);
                    let Some(st) = s.streams.readables.get_mut(&sid) else {
                        c.throw_type_error("Stream is gone");
                        return;
                    };
                    let Some(pi) = st.pending_pull_intos.pop_front() else {
                        c.throw_type_error("No pending BYOB read");
                        return;
                    };
                    if let Some(r) = s.streams.byob_requests.get_mut(&receiver) {
                        r.active = false;
                    }
                    st.active_byob_req_id = None;
                    st.active_byob_req_val = 0;
                    let is_closed = st.status == ReadableStatus::Closed;
                    if new_len == 0 && !is_closed {
                        st.pending_pull_intos.push_front(pi);
                        c.throw_type_error("view cannot be empty on an open stream");
                        return;
                    }
                    let old_view = pi.view_val;
                    let res_id = pi.resolver_id;
                    let dst = s.allocate_id();
                    let res = s.allocate_id();
                    c.drop_later(dst);
                    c.drop_later(res);
                    c.transfer_view(
                        new_view,
                        dst,
                        0,
                        new_len,
                        view_kind as u32,
                        None,
                        Box::new(move |s2, c2, fb2| {
                            if fb2.ok() {
                                c2.new_read_result(res, dst, is_closed && new_len == 0);
                                c2.resolve_promise(res_id, res);
                            } else {
                                let e = new_type_error(s2, c2, "Failed to transfer new BYOB view");
                                c2.drop_later(e);
                                c2.reject_promise(res_id, e);
                            }
                            c2.drop_later(old_view);
                            c2.drop_later(res_id);
                            pull_if_needed(s2, c2, sid);
                            c2.done();
                        }),
                    );
                }),
            );
            true
        }
        _ => false,
    }
}

fn construct_readable(session: &mut Session, ctx: &mut ScriptCtx, args: &[u64]) {
    let source = args.first().copied();
    let strategy = args.get(1).copied();
    let realm = ctx.realm;
    if let Some(src_val) = source {
        ctx.inspect(
            src_val,
            ABSENT,
            Box::new(move |s, c, fb| {
                if !matches!(
                    fb.js_type,
                    JsType::Undefined
                        | JsType::Null
                        | JsType::Object
                        | JsType::Function
                        | JsType::Native
                ) {
                    c.throw_type_error("Underlying source must be an object");
                    return;
                }
                let src = if matches!(fb.js_type, JsType::Undefined | JsType::Null) {
                    0
                } else {
                    src_val
                };
                read_source_fields(s, c, realm, src, strategy);
            }),
        );
    } else {
        read_source_fields(session, ctx, realm, 0, strategy);
    }
}

fn read_source_fields(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    realm: u32,
    src: u64,
    strategy: Option<u64>,
) {
    if src == 0 {
        read_strategy(session, ctx, realm, 0, false, 0, 0, 0, strategy);
        return;
    }
    let type_val = session.allocate_id();
    let start_val = session.allocate_id();
    let pull_val = session.allocate_id();
    let cancel_val = session.allocate_id();
    ctx.drop_later(type_val);
    ctx.get_prop(
        src,
        type_val,
        "type",
        Box::new(move |s, c, fb| {
            if !fb.ok() {
                c.throw_val(type_val);
                return;
            }
            let check_type = move |_s2: &mut Session, c2: &mut ScriptCtx, is_byte: bool| {
                c2.get_prop(
                    src,
                    start_val,
                    "start",
                    Box::new(move |_s3, c3, fb3| {
                        if !fb3.ok() {
                            c3.throw_val(start_val);
                            return;
                        }
                        if fb3.js_type != JsType::Undefined && !is_js_callable(fb3.js_type) {
                            c3.throw_type_error("start must be a function");
                            return;
                        }
                        let start_fn = if fb3.js_type == JsType::Function {
                            start_val
                        } else {
                            0
                        };
                        c3.get_prop(
                            src,
                            pull_val,
                            "pull",
                            Box::new(move |_s4, c4, fb4| {
                                if !fb4.ok() {
                                    c4.throw_val(pull_val);
                                    return;
                                }
                                if fb4.js_type != JsType::Undefined && !is_js_callable(fb4.js_type)
                                {
                                    c4.throw_type_error("pull must be a function");
                                    return;
                                }
                                let pull_fn = if fb4.js_type == JsType::Function {
                                    pull_val
                                } else {
                                    0
                                };
                                c4.get_prop(
                                    src,
                                    cancel_val,
                                    "cancel",
                                    Box::new(move |s5, c5, fb5| {
                                        if !fb5.ok() {
                                            c5.throw_val(cancel_val);
                                            return;
                                        }
                                        if fb5.js_type != JsType::Undefined
                                            && !is_js_callable(fb5.js_type)
                                        {
                                            c5.throw_type_error("cancel must be a function");
                                            return;
                                        }
                                        let cancel_fn = if fb5.js_type == JsType::Function {
                                            cancel_val
                                        } else {
                                            0
                                        };
                                        read_strategy(
                                            s5, c5, realm, src, is_byte, start_fn, pull_fn,
                                            cancel_fn, strategy,
                                        );
                                    }),
                                );
                            }),
                        );
                    }),
                );
            };
            if fb.js_type == JsType::Undefined {
                check_type(s, c, false);
            } else {
                let err_slot = s.allocate_id();
                c.drop_later(err_slot);
                c.to_string(
                    type_val,
                    err_slot,
                    Box::new(move |s2, c2, fb2| {
                        if !fb2.ok() {
                            c2.throw_val(err_slot);
                            return;
                        }
                        let ty = String::from_utf16_lossy(fb2.utf16());
                        if ty != "bytes" {
                            c2.throw_range_error("Invalid ReadableStream type");
                            return;
                        }
                        check_type(s2, c2, true);
                    }),
                );
            }
        }),
    );
}

#[allow(clippy::too_many_arguments)]
fn read_strategy(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    realm: u32,
    src: u64,
    is_byte: bool,
    start_fn: u64,
    pull_fn: u64,
    cancel_fn: u64,
    strategy: Option<u64>,
) {
    let default_hwm = if is_byte { 0.0 } else { 1.0 };
    let Some(strat_val) = strategy else {
        finish_construct(
            session,
            ctx,
            realm,
            src,
            is_byte,
            start_fn,
            pull_fn,
            cancel_fn,
            0,
            default_hwm,
        );
        return;
    };
    ctx.inspect(
        strat_val,
        ABSENT,
        Box::new(move |s, c, fb| {
            if matches!(fb.js_type, JsType::Undefined | JsType::Null) {
                finish_construct(
                    s,
                    c,
                    realm,
                    src,
                    is_byte,
                    start_fn,
                    pull_fn,
                    cancel_fn,
                    0,
                    default_hwm,
                );
                return;
            }
            let size_val = s.allocate_id();
            let hwm_val = s.allocate_id();
            c.drop_later(hwm_val);
            c.get_prop(
                strat_val,
                size_val,
                "size",
                Box::new(move |_s2, c2, fb2| {
                    if !fb2.ok() {
                        c2.throw_val(size_val);
                        return;
                    }
                    if is_byte && fb2.js_type != JsType::Undefined {
                        c2.throw_type_error("Byte stream cannot have a strategy size function");
                        return;
                    }
                    if fb2.js_type != JsType::Undefined && !is_js_callable(fb2.js_type) {
                        c2.throw_type_error("strategy.size must be a function");
                        return;
                    }
                    let size_fn = if fb2.js_type == JsType::Function {
                        size_val
                    } else {
                        0
                    };
                    c2.get_prop(
                        strat_val,
                        hwm_val,
                        "highWaterMark",
                        Box::new(move |s3, c3, fb3| {
                            if !fb3.ok() {
                                c3.throw_val(hwm_val);
                                return;
                            }
                            if fb3.js_type == JsType::Undefined {
                                finish_construct(
                                    s3,
                                    c3,
                                    realm,
                                    src,
                                    is_byte,
                                    start_fn,
                                    pull_fn,
                                    cancel_fn,
                                    size_fn,
                                    default_hwm,
                                );
                                return;
                            }
                            let err_slot = s3.allocate_id();
                            c3.drop_later(err_slot);
                            c3.to_number(
                                hwm_val,
                                err_slot,
                                Box::new(move |s4, c4, fb4| {
                                    if !fb4.ok() {
                                        c4.throw_val(err_slot);
                                        return;
                                    }
                                    if fb4.number.is_nan() || fb4.number < 0.0 {
                                        c4.throw_range_error(
                                            "highWaterMark must be a non-negative number",
                                        );
                                        return;
                                    }
                                    finish_construct(
                                        s4, c4, realm, src, is_byte, start_fn, pull_fn, cancel_fn,
                                        size_fn, fb4.number,
                                    );
                                }),
                            );
                        }),
                    );
                }),
            );
        }),
    );
}

#[allow(clippy::too_many_arguments)]
fn finish_construct(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    realm: u32,
    src: u64,
    is_byte: bool,
    start_fn: u64,
    pull_fn: u64,
    cancel_fn: u64,
    size_fn: u64,
    high_water_mark: f64,
) {
    let (stream_id, stream_brand) =
        insert_stream_obj(session, realm, "ReadableStream", StreamObjKind::Readable);
    let ctrl_iface = if is_byte {
        "ReadableByteStreamController"
    } else {
        "ReadableStreamDefaultController"
    };
    let ctrl_kind = if is_byte {
        StreamObjKind::ByteController
    } else {
        StreamObjKind::DefaultController
    };
    let (ctrl_id, ctrl_brand) = insert_stream_obj(session, realm, ctrl_iface, ctrl_kind);
    let ctrl_val = session.allocate_id();
    ctx.wrap_native(ctrl_val, ctrl_id, ctrl_brand);
    let state = ReadableState {
        realm,
        status: ReadableStatus::Readable,
        is_byte,
        disturbed: false,
        close_requested: false,
        pulling: false,
        pull_again: false,
        started: false,
        queue: VecDeque::new(),
        queue_total_size: 0.0,
        high_water_mark,
        ctrl_id,
        ctrl_val,
        reader_id: None,
        reader_is_byob: false,
        closed_promise: 0,
        closed_resolver: 0,
        stored_error: 0,
        pull_fn,
        cancel_fn,
        size_fn,
        source_val: src,
        pending_reads: VecDeque::new(),
        pending_pull_intos: VecDeque::new(),
        active_byob_req_id: None,
        active_byob_req_val: 0,
        on_pull: None,
        on_cancel: None,
    };
    if is_byte {
        session.streams.byte_controllers.insert(ctrl_id, stream_id);
    } else {
        session
            .streams
            .default_controllers
            .insert(ctrl_id, stream_id);
    }
    ctx.keep(src);
    session.streams.readables.insert(stream_id, state);
    if start_fn == 0 {
        if let Some(st) = session.streams.readables.get_mut(&stream_id) {
            st.started = true;
        }
        pull_if_needed(session, ctx, stream_id);
        ctx.ret_bind(stream_id, stream_brand);
        return;
    }
    let start_res = session.allocate_id();
    let prom_val = session.allocate_id();
    ctx.drop_later(start_res);
    ctx.drop_later(prom_val);
    ctx.call(
        start_fn,
        src,
        start_res,
        vec![ctrl_val],
        Box::new(move |s, c, fb| {
            if !fb.ok() {
                c.throw_val(start_res);
                return;
            }
            c.adopt_promise(prom_val, start_res);
            let ok = add_reaction(s, realm, move |s2, c2, _| {
                if let Some(st) = s2.streams.readables.get_mut(&stream_id) {
                    st.started = true;
                }
                pull_if_needed(s2, c2, stream_id);
            });
            let err = add_reaction(s, realm, move |s2, c2, e| {
                error_stream(s2, c2, stream_id, e);
            });
            c.then_promise(prom_val, ok, err, true);
            c.ret_bind(stream_id, stream_brand);
        }),
    );
}

fn create_async_iterator(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    stream_id: u64,
    prevent_cancel: bool,
) {
    let Ok((reader_id, _)) = acquire_default_reader(session, ctx, stream_id) else {
        ctx.throw_type_error("ReadableStream is locked");
        return;
    };
    let realm = ctx.realm;
    let finished = Rc::new(std::cell::Cell::new(false));
    let finished_next = finished.clone();
    let next_cb = add_callback(session, realm, move |s, c, _this, _args| {
        if finished_next.get() {
            let undef = s.allocate_id();
            let obj = s.allocate_id();
            c.drop_later(undef);
            c.drop_later(obj);
            c.new_undefined(undef);
            c.new_read_result(obj, undef, true);
            c.ret_val(obj);
            return;
        }
        let inner = s.allocate_id();
        let out_prom = s.allocate_id();
        let out_res = s.allocate_id();
        c.drop_later(inner);
        c.drop_later(out_prom);
        c.new_promise(out_prom, out_res);
        read_default(s, c, stream_id, inner);
        let fin_ok = finished_next.clone();
        let ok = add_reaction(s, realm, move |s2, c2, res_obj| {
            let done_val = s2.allocate_id();
            c2.drop_later(done_val);
            c2.get_prop(
                res_obj,
                done_val,
                "done",
                Box::new(move |s3, c3, fb| {
                    if fb.ok() && fb.flag_bool() {
                        fin_ok.set(true);
                        release_reader_lock(s3, c3, stream_id, reader_id);
                    }
                    c3.resolve_promise(out_res, res_obj);
                    c3.drop_later(out_res);
                }),
            );
        });
        let fin_err = finished_next.clone();
        let err = add_reaction(s, realm, move |s2, c2, e| {
            fin_err.set(true);
            release_reader_lock(s2, c2, stream_id, reader_id);
            c2.reject_promise(out_res, e);
            c2.drop_later(out_res);
        });
        c.then_promise(inner, ok, err, true);
        c.ret_val(out_prom);
    });
    let finished_ret = finished;
    let ret_cb = add_callback(session, realm, move |s, c, _this, args| {
        let val = args.first().copied().unwrap_or_else(|| {
            let u = s.allocate_id();
            c.drop_later(u);
            c.new_undefined(u);
            u
        });
        if finished_ret.get() {
            let obj = s.allocate_id();
            c.drop_later(obj);
            c.new_read_result(obj, val, true);
            c.ret_val(obj);
            return;
        }
        finished_ret.set(true);
        if prevent_cancel {
            release_reader_lock(s, c, stream_id, reader_id);
            let obj = s.allocate_id();
            c.drop_later(obj);
            c.new_read_result(obj, val, true);
            c.ret_val(obj);
            return;
        }
        let cp = s.allocate_id();
        let out_prom = s.allocate_id();
        let out_res = s.allocate_id();
        c.drop_later(cp);
        c.drop_later(out_prom);
        c.new_promise(out_prom, out_res);
        c.keep(val);
        perform_cancel(s, c, stream_id, val, cp);
        release_reader_lock(s, c, stream_id, reader_id);
        let ok = add_reaction(s, realm, move |s2, c2, _| {
            let obj = s2.allocate_id();
            c2.drop_later(obj);
            c2.drop_later(val);
            c2.new_read_result(obj, val, true);
            c2.resolve_promise(out_res, obj);
            c2.drop_later(out_res);
        });
        let err = add_reaction(s, realm, move |_, c2, e| {
            c2.drop_later(val);
            c2.reject_promise(out_res, e);
            c2.drop_later(out_res);
        });
        c.then_promise(cp, ok, err, true);
        c.ret_val(out_prom);
    });
    let iter = session.allocate_id();
    ctx.drop_later(iter);
    ctx.new_async_iter(iter, next_cb, ret_cb, "ReadableStreamAsyncIterator");
    ctx.ret_val(iter);
}

pub(crate) fn perform_tee(session: &mut Session, ctx: &mut ScriptCtx, stream_id: u64) {
    match perform_tee_pair(session, ctx, stream_id) {
        Ok((_b1, v1, _b2, v2)) => {
            let pair = session.allocate_id();
            ctx.drop_later(pair);
            ctx.new_pair_array(pair, v1, v2);
            ctx.drop_later(v1);
            ctx.drop_later(v2);
            ctx.ret_val(pair);
        }
        Err(msg) => ctx.throw_type_error(msg),
    }
}

pub(crate) fn perform_tee_pair(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    stream_id: u64,
) -> Result<(u64, u64, u64, u64), &'static str> {
    let Some(st) = session.streams.readables.get(&stream_id) else {
        return Err("Invalid ReadableStream");
    };
    let is_byte = st.is_byte;
    let realm = st.realm;
    let (_reader_id, _) = acquire_default_reader(session, ctx, stream_id)?;

    struct TeeState {
        reading: bool,
        canceled: [bool; 2],
        reasons: [u64; 2],
        branches: [u64; 2],
        cancel_prom: u64,
        cancel_res: u64,
        cancel_resolved: bool,
        closed: bool,
    }
    let cancel_prom = session.allocate_id();
    let cancel_res = session.allocate_id();
    ctx.new_promise(cancel_prom, cancel_res);
    let tee = Rc::new(std::cell::RefCell::new(TeeState {
        reading: false,
        canceled: [false, false],
        reasons: [0, 0],
        branches: [0, 0],
        cancel_prom,
        cancel_res,
        cancel_resolved: false,
        closed: false,
    }));

    let tee_p = tee.clone();
    let pull_hook: PullHook = Rc::new(move |s, c, _| {
        {
            let mut ts = tee_p.borrow_mut();
            if ts.reading || ts.closed {
                return;
            }
            ts.reading = true;
        }
        let rp = s.allocate_id();
        c.drop_later(rp);
        read_default(s, c, stream_id, rp);
        let ts_ok = tee_p.clone();
        let ok = add_reaction(s, realm, move |s2, c2, res_obj| {
            let done_val = s2.allocate_id();
            let chunk_val = s2.allocate_id();
            c2.drop_later(done_val);
            c2.get_prop(
                res_obj,
                done_val,
                "done",
                Box::new(move |s3, c3, fb| {
                    let is_done = fb.ok() && fb.flag_bool();
                    if is_done {
                        let (branches, resolve_res) = {
                            let mut ts = ts_ok.borrow_mut();
                            ts.reading = false;
                            ts.closed = true;
                            let resolve_res = if !ts.cancel_resolved {
                                ts.cancel_resolved = true;
                                Some(ts.cancel_res)
                            } else {
                                None
                            };
                            (ts.branches, resolve_res)
                        };
                        if let Some(res) = resolve_res {
                            let u = s3.allocate_id();
                            c3.drop_later(u);
                            c3.new_undefined(u);
                            c3.resolve_promise(res, u);
                        }
                        for b in branches {
                            close_stream(s3, c3, b);
                        }
                        return;
                    }
                    c3.get_prop(
                        res_obj,
                        chunk_val,
                        "value",
                        Box::new(move |s4, c4, _| {
                            let (canceled, branches) = {
                                let mut ts = ts_ok.borrow_mut();
                                ts.reading = false;
                                (ts.canceled, ts.branches)
                            };
                            if is_byte {
                                c4.read_bytes(
                                    chunk_val,
                                    Box::new(move |s5, c5, fb5| {
                                        if fb5.ok() {
                                            let bytes = fb5.bytes().to_vec();
                                            if !canceled[0] {
                                                enqueue_bytes(s5, c5, branches[0], bytes.clone());
                                            }
                                            if !canceled[1] {
                                                enqueue_bytes(s5, c5, branches[1], bytes);
                                            }
                                        }
                                        c5.drop_later(chunk_val);
                                    }),
                                );
                            } else {
                                let mut stored = 0u32;
                                if !canceled[0]
                                    && enqueue_value(s4, c4, branches[0], chunk_val, 1.0)
                                {
                                    stored += 1;
                                }
                                if !canceled[1]
                                    && enqueue_value(s4, c4, branches[1], chunk_val, 1.0)
                                {
                                    stored += 1;
                                }
                                if stored == 2 {
                                    s4.script.add_ref(chunk_val);
                                } else if stored == 0 {
                                    c4.drop_later(chunk_val);
                                }
                            }
                        }),
                    );
                }),
            );
        });
        let ts_err = tee_p.clone();
        let err = add_reaction(s, realm, move |s2, c2, e| {
            let (branches, resolve_res) = {
                let mut ts = ts_err.borrow_mut();
                ts.reading = false;
                ts.closed = true;
                let resolve_res = if !ts.cancel_resolved {
                    ts.cancel_resolved = true;
                    Some(ts.cancel_res)
                } else {
                    None
                };
                (ts.branches, resolve_res)
            };
            if let Some(res) = resolve_res {
                let u = s2.allocate_id();
                c2.drop_later(u);
                c2.new_undefined(u);
                c2.resolve_promise(res, u);
            }
            let mut stored = 0u32;
            for b in branches {
                if error_stream(s2, c2, b, e) {
                    stored += 1;
                }
            }
            if stored == 2 {
                s2.script.add_ref(e);
            }
        });
        c.then_promise(rp, ok, err, true);
    });

    let make_cancel = |idx: usize| -> CancelHook {
        let tc = tee.clone();
        Rc::new(move |s, c, _, reason| {
            let src_done = s
                .streams
                .readables
                .get(&stream_id)
                .is_some_and(|r| r.status != ReadableStatus::Readable);
            let done_early = {
                let mut ts = tc.borrow_mut();
                if ts.closed || src_done {
                    let resolve_res = if !ts.cancel_resolved {
                        ts.cancel_resolved = true;
                        Some(ts.cancel_res)
                    } else {
                        None
                    };
                    Some((resolve_res, ts.cancel_prom))
                } else {
                    None
                }
            };
            if let Some((resolve_res, prom)) = done_early {
                if let Some(res) = resolve_res {
                    let u = s.allocate_id();
                    c.drop_later(u);
                    c.new_undefined(u);
                    c.resolve_promise(res, u);
                }
                return Some(prom);
            }
            c.keep(reason);
            let both = {
                let mut ts = tc.borrow_mut();
                ts.canceled[idx] = true;
                ts.reasons[idx] = reason;
                if ts.canceled[0] && ts.canceled[1] {
                    Some((ts.reasons, ts.cancel_res, ts.cancel_prom))
                } else {
                    None
                }
            };
            if let Some(([r0, r1], res, prom)) = both {
                let pair = s.allocate_id();
                let cp = s.allocate_id();
                c.drop_later(pair);
                c.drop_later(cp);
                c.drop_later(r0);
                c.drop_later(r1);
                c.new_pair_array(pair, r0, r1);
                perform_cancel(s, c, stream_id, pair, cp);
                let tc_ok = tc.clone();
                let ok = add_reaction(s, realm, move |s2, c2, _| {
                    let should_resolve = {
                        let mut ts = tc_ok.borrow_mut();
                        if !ts.cancel_resolved {
                            ts.cancel_resolved = true;
                            true
                        } else {
                            false
                        }
                    };
                    if should_resolve {
                        let u = s2.allocate_id();
                        c2.drop_later(u);
                        c2.new_undefined(u);
                        c2.resolve_promise(res, u);
                    }
                });
                let tc_err = tc.clone();
                let err = add_reaction(s, realm, move |_, c2, e| {
                    let should_resolve = {
                        let mut ts = tc_err.borrow_mut();
                        if !ts.cancel_resolved {
                            ts.cancel_resolved = true;
                            true
                        } else {
                            false
                        }
                    };
                    if should_resolve {
                        c2.reject_promise(res, e);
                    }
                });
                c.then_promise(cp, ok, err, true);
                return Some(prom);
            }
            Some(tc.borrow().cancel_prom)
        })
    };

    let (b1, v1) = create_internal(
        session,
        ctx,
        realm,
        is_byte,
        1.0,
        0,
        Some(pull_hook.clone()),
        Some(make_cancel(0)),
    );
    let (b2, v2) = create_internal(
        session,
        ctx,
        realm,
        is_byte,
        1.0,
        0,
        Some(pull_hook),
        Some(make_cancel(1)),
    );
    tee.borrow_mut().branches = [b1, b2];
    Ok((b1, v1, b2, v2))
}
