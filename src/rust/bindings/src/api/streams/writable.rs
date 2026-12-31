//! WritableStream, WritableStreamDefaultWriter, WritableStreamDefaultController
//! (with real AbortSignal created via `api::events::abort::create_signal`).
use super::{StreamObjKind, add_reaction, insert_stream_obj, is_js_callable, new_type_error};
use crate::api::events::abort;
use crate::bridge::script_ops::{ABSENT, JsType, ScriptCtx, ScriptEngine};
use crate::runtime::session::Session;
use std::collections::VecDeque;
use std::rc::Rc;

pub(crate) type WriteHook = Rc<dyn Fn(&mut Session, &mut ScriptCtx, u64, u64) -> Option<u64>>;
pub(crate) type CloseHook = Rc<dyn Fn(&mut Session, &mut ScriptCtx, u64) -> Option<u64>>;
pub(crate) type AbortHook = Rc<dyn Fn(&mut Session, &mut ScriptCtx, u64, u64) -> Option<u64>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WritableStatus {
    Writable,
    Erroring,
    Errored,
    Closed,
}

pub(crate) struct WriteRequest {
    pub(crate) chunk: u64,
    pub(crate) size: f64,
    pub(crate) is_close: bool,
    pub(crate) resolver_id: u64,
}

pub(crate) struct WritableState {
    pub(crate) realm: u32,
    pub(crate) status: WritableStatus,
    pub(crate) started: bool,
    pub(crate) writing: bool,
    pub(crate) close_queued: bool,
    pub(crate) backpressure: bool,
    pub(crate) queue: VecDeque<WriteRequest>,
    pub(crate) queue_total_size: f64,
    pub(crate) high_water_mark: f64,
    #[allow(dead_code)]
    pub(crate) ctrl_id: u64,
    pub(crate) ctrl_val: u64,
    pub(crate) signal_id: u64,
    pub(crate) signal_val: u64,
    pub(crate) writer_id: Option<u64>,
    pub(crate) ready_promise: u64,
    pub(crate) ready_resolver: u64,
    pub(crate) closed_promise: u64,
    pub(crate) closed_resolver: u64,
    pub(crate) stored_error: u64,
    pub(crate) pending_abort_prom: u64,
    pub(crate) pending_abort_res: u64,
    pub(crate) pending_abort_reason: u64,
    pub(crate) pending_close_res: u64,
    pub(crate) sink_val: u64,
    pub(crate) write_fn: u64,
    pub(crate) close_fn: u64,
    pub(crate) abort_fn: u64,
    pub(crate) size_fn: u64,
    pub(crate) on_write: Option<WriteHook>,
    pub(crate) on_close: Option<CloseHook>,
    pub(crate) on_abort: Option<AbortHook>,
}

impl WritableState {
    pub(crate) fn locked(&self) -> bool {
        self.writer_id.is_some()
    }

    pub(crate) fn desired_size(&self) -> Option<f64> {
        match self.status {
            WritableStatus::Errored | WritableStatus::Erroring => None,
            WritableStatus::Closed => Some(0.0),
            WritableStatus::Writable => Some(self.high_water_mark - self.queue_total_size),
        }
    }

    pub(crate) fn drop_values(self, realm: u32, script: &mut ScriptEngine) {
        script.queue_drop(realm, self.ctrl_val);
        script.queue_drop(realm, self.signal_val);
        script.queue_drop(realm, self.ready_promise);
        script.queue_drop(realm, self.ready_resolver);
        script.queue_drop(realm, self.closed_promise);
        script.queue_drop(realm, self.closed_resolver);
        script.queue_drop(realm, self.stored_error);
        script.queue_drop(realm, self.pending_abort_prom);
        script.queue_drop(realm, self.pending_abort_res);
        script.queue_drop(realm, self.pending_abort_reason);
        script.queue_drop(realm, self.pending_close_res);
        script.queue_drop(realm, self.sink_val);
        script.queue_drop(realm, self.write_fn);
        script.queue_drop(realm, self.close_fn);
        script.queue_drop(realm, self.abort_fn);
        script.queue_drop(realm, self.size_fn);
        for q in self.queue {
            script.queue_drop(realm, q.chunk);
            script.queue_drop(realm, q.resolver_id);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn create_internal(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    realm: u32,
    high_water_mark: f64,
    size_fn: u64,
    on_write: Option<WriteHook>,
    on_close: Option<CloseHook>,
    on_abort: Option<AbortHook>,
) -> (u64, u64) {
    let (stream_id, stream_brand) =
        insert_stream_obj(session, realm, "WritableStream", StreamObjKind::Writable);
    let (ctrl_id, ctrl_brand) = insert_stream_obj(
        session,
        realm,
        "WritableStreamDefaultController",
        StreamObjKind::WritableController,
    );
    let signal_id = abort::create_signal(session);
    let signal_brand = *session.plan.classes.get("AbortSignal").unwrap_or(&0);
    let stream_val = session.allocate_id();
    let ctrl_val = session.allocate_id();
    let signal_val = session.allocate_id();
    ctx.wrap_native(stream_val, stream_id, stream_brand);
    ctx.wrap_native(ctrl_val, ctrl_id, ctrl_brand);
    ctx.wrap_native(signal_val, signal_id, signal_brand);
    let backpressure = high_water_mark <= 0.0;
    let state = WritableState {
        realm,
        status: WritableStatus::Writable,
        started: true,
        writing: false,
        close_queued: false,
        backpressure,
        queue: VecDeque::new(),
        queue_total_size: 0.0,
        high_water_mark,
        ctrl_id,
        ctrl_val,
        signal_id,
        signal_val,
        writer_id: None,
        ready_promise: 0,
        ready_resolver: 0,
        closed_promise: 0,
        closed_resolver: 0,
        stored_error: 0,
        pending_abort_prom: 0,
        pending_abort_res: 0,
        pending_abort_reason: 0,
        pending_close_res: 0,
        sink_val: 0,
        write_fn: 0,
        close_fn: 0,
        abort_fn: 0,
        size_fn,
        on_write,
        on_close,
        on_abort,
    };
    session
        .streams
        .writable_controllers
        .insert(ctrl_id, stream_id);
    session.streams.writables.insert(stream_id, state);
    (stream_id, stream_val)
}

pub(crate) fn update_backpressure(session: &mut Session, ctx: &mut ScriptCtx, stream_id: u64) {
    let (bp, old_p, old_r) = {
        let Some(st) = session.streams.writables.get_mut(&stream_id) else {
            return;
        };
        if st.status != WritableStatus::Writable || st.close_queued {
            return;
        }
        let bp = (st.high_water_mark - st.queue_total_size) <= 0.0;
        if bp == st.backpressure {
            return;
        }
        st.backpressure = bp;
        if st.writer_id.is_none() {
            return;
        }
        (bp, st.ready_promise, st.ready_resolver)
    };
    if bp {
        let p = session.allocate_id();
        let r = session.allocate_id();
        ctx.new_promise(p, r);
        ctx.drop_later(old_p);
        ctx.drop_later(old_r);
        if let Some(st) = session.streams.writables.get_mut(&stream_id) {
            st.ready_promise = p;
            st.ready_resolver = r;
        }
    } else if old_r != 0 {
        let u = session.allocate_id();
        ctx.drop_later(u);
        ctx.new_undefined(u);
        ctx.resolve_promise(old_r, u);
    }
}

pub(crate) fn start_erroring(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    stream_id: u64,
    err_val: u64,
) -> bool {
    let Some(st) = session.streams.writables.get_mut(&stream_id) else {
        return false;
    };
    if st.status != WritableStatus::Writable {
        return false;
    }
    st.status = WritableStatus::Erroring;
    st.stored_error = err_val;
    ctx.keep(err_val);
    let signal_id = st.signal_id;
    let signal_val = st.signal_val;
    ctx.store_internal(signal_val, err_val);
    ctx.trigger_effect(signal_id);
    if !st.writing {
        finish_erroring(session, ctx, stream_id);
    }
    true
}

pub(crate) fn finish_erroring(session: &mut Session, ctx: &mut ScriptCtx, stream_id: u64) {
    let Some(st) = session.streams.writables.get_mut(&stream_id) else {
        return;
    };
    if st.status == WritableStatus::Errored {
        return;
    }
    st.status = WritableStatus::Errored;
    let err = st.stored_error;
    let queued: Vec<WriteRequest> = st.queue.drain(..).collect();
    st.queue_total_size = 0.0;
    let ready_prom = st.ready_promise;
    let ready_res = st.ready_resolver;
    let closed_prom = st.closed_promise;
    let closed_res = st.closed_resolver;
    let close_res = st.pending_close_res;
    let abort_res = st.pending_abort_res;
    st.pending_close_res = 0;
    st.pending_abort_res = 0;
    st.pending_abort_prom = 0;
    let bp = st.backpressure;
    for q in queued {
        ctx.reject_promise(q.resolver_id, err);
        ctx.drop_later(q.chunk);
        ctx.drop_later(q.resolver_id);
    }
    if close_res != 0 {
        ctx.reject_promise(close_res, err);
    }
    if ready_res != 0 && bp {
        ctx.reject_promise(ready_res, err);
        if ready_prom != 0 {
            ctx.mark_handled(ready_prom);
        }
    }
    if closed_res != 0 {
        ctx.reject_promise(closed_res, err);
        if closed_prom != 0 {
            ctx.mark_handled(closed_prom);
        }
    }
    if abort_res != 0 {
        let u = session.allocate_id();
        ctx.drop_later(u);
        ctx.new_undefined(u);
        ctx.resolve_promise(abort_res, u);
    }
}

pub(crate) fn advance_queue(session: &mut Session, ctx: &mut ScriptCtx, stream_id: u64) {
    let Some(st) = session.streams.writables.get_mut(&stream_id) else {
        return;
    };
    if !st.started
        || st.writing
        || st.status == WritableStatus::Errored
        || st.status == WritableStatus::Closed
    {
        return;
    }
    let Some(req) = st.queue.pop_front() else {
        if st.status == WritableStatus::Erroring {
            finish_erroring(session, ctx, stream_id);
        }
        return;
    };
    st.writing = true;
    let realm = st.realm;
    if req.is_close {
        let on_close = st.on_close.clone();
        let close_fn = st.close_fn;
        let sink_val = st.sink_val;
        let finalize = move |s: &mut Session, c: &mut ScriptCtx, err: Option<u64>| {
            if let Some(st2) = s.streams.writables.get_mut(&stream_id) {
                st2.writing = false;
            }
            if let Some(e) = err {
                c.reject_promise(req.resolver_id, e);
                start_erroring(s, c, stream_id, e);
                finish_erroring(s, c, stream_id);
                return;
            }
            let u = s.allocate_id();
            c.drop_later(u);
            c.new_undefined(u);
            c.resolve_promise(req.resolver_id, u);
            if let Some(st2) = s.streams.writables.get_mut(&stream_id) {
                st2.status = WritableStatus::Closed;
                let closed_res = st2.closed_resolver;
                if closed_res != 0 {
                    c.resolve_promise(closed_res, u);
                }
            }
        };
        if let Some(hook) = on_close {
            if let Some(prom) = hook(session, ctx, stream_id) {
                let adopted = session.allocate_id();
                ctx.drop_later(adopted);
                ctx.adopt_promise(adopted, prom);
                let ok = add_reaction(session, realm, move |s2, c2, _| {
                    finalize(s2, c2, None);
                });
                let err = add_reaction(session, realm, move |s2, c2, e| {
                    finalize(s2, c2, Some(e));
                });
                ctx.then_promise(adopted, ok, err, true);
            } else {
                finalize(session, ctx, None);
            }
            return;
        }
        if close_fn == 0 {
            finalize(session, ctx, None);
            return;
        }
        let call_res = session.allocate_id();
        ctx.drop_later(call_res);
        ctx.call(
            close_fn,
            sink_val,
            call_res,
            vec![],
            Box::new(move |s, c, fb| {
                if !fb.ok() {
                    if let Some(st2) = s.streams.writables.get_mut(&stream_id) {
                        st2.writing = false;
                    }
                    c.reject_promise(req.resolver_id, call_res);
                    start_erroring(s, c, stream_id, call_res);
                    finish_erroring(s, c, stream_id);
                    return;
                }
                let adopted = s.allocate_id();
                c.drop_later(adopted);
                c.adopt_promise(adopted, call_res);
                let ok = add_reaction(s, realm, move |s2, c2, _| {
                    let u = s2.allocate_id();
                    c2.drop_later(u);
                    c2.new_undefined(u);
                    c2.resolve_promise(req.resolver_id, u);
                    if let Some(st2) = s2.streams.writables.get_mut(&stream_id) {
                        st2.writing = false;
                        st2.status = WritableStatus::Closed;
                        if st2.closed_resolver != 0 {
                            c2.resolve_promise(st2.closed_resolver, u);
                        }
                    }
                });
                let err = add_reaction(s, realm, move |s2, c2, e| {
                    if let Some(st2) = s2.streams.writables.get_mut(&stream_id) {
                        st2.writing = false;
                    }
                    c2.reject_promise(req.resolver_id, e);
                    start_erroring(s2, c2, stream_id, e);
                    finish_erroring(s2, c2, stream_id);
                });
                c.then_promise(adopted, ok, err, true);
            }),
        );
        return;
    }

    let chunk = req.chunk;
    let size = req.size;
    let w_res = req.resolver_id;
    let on_write = st.on_write.clone();
    let write_fn = st.write_fn;
    let sink_val = st.sink_val;
    let ctrl_val = st.ctrl_val;

    let complete_ok = move |s: &mut Session, c: &mut ScriptCtx| {
        if let Some(st2) = s.streams.writables.get_mut(&stream_id) {
            st2.writing = false;
            st2.queue_total_size = (st2.queue_total_size - size).max(0.0);
        }
        let u = s.allocate_id();
        c.drop_later(u);
        c.new_undefined(u);
        c.resolve_promise(w_res, u);
        c.drop_later(chunk);
        c.drop_later(w_res);
        if s.streams
            .writables
            .get(&stream_id)
            .is_some_and(|st2| st2.status == WritableStatus::Erroring)
        {
            finish_erroring(s, c, stream_id);
        } else {
            update_backpressure(s, c, stream_id);
            advance_queue(s, c, stream_id);
        }
    };

    if let Some(hook) = on_write {
        if let Some(prom) = hook(session, ctx, stream_id, chunk) {
            let adopted = session.allocate_id();
            ctx.drop_later(adopted);
            ctx.adopt_promise(adopted, prom);
            let ok = add_reaction(session, realm, move |s2, c2, _| {
                if let Some(st2) = s2.streams.writables.get_mut(&stream_id) {
                    st2.writing = false;
                    st2.queue_total_size = (st2.queue_total_size - size).max(0.0);
                }
                let u = s2.allocate_id();
                c2.drop_later(u);
                c2.new_undefined(u);
                c2.resolve_promise(w_res, u);
                c2.drop_later(chunk);
                c2.drop_later(w_res);
                if s2
                    .streams
                    .writables
                    .get(&stream_id)
                    .is_some_and(|st2| st2.status == WritableStatus::Erroring)
                {
                    finish_erroring(s2, c2, stream_id);
                } else {
                    update_backpressure(s2, c2, stream_id);
                    advance_queue(s2, c2, stream_id);
                }
            });
            let err = add_reaction(session, realm, move |s2, c2, e| {
                if let Some(st2) = s2.streams.writables.get_mut(&stream_id) {
                    st2.writing = false;
                    st2.queue_total_size = (st2.queue_total_size - size).max(0.0);
                }
                c2.reject_promise(w_res, e);
                c2.drop_later(chunk);
                c2.drop_later(w_res);
                start_erroring(s2, c2, stream_id, e);
                finish_erroring(s2, c2, stream_id);
            });
            ctx.then_promise(adopted, ok, err, true);
        } else {
            complete_ok(session, ctx);
        }
        return;
    }

    if write_fn == 0 {
        complete_ok(session, ctx);
        return;
    }
    let call_res = session.allocate_id();
    ctx.drop_later(call_res);
    ctx.call(
        write_fn,
        sink_val,
        call_res,
        vec![chunk, ctrl_val],
        Box::new(move |s, c, fb| {
            if !fb.ok() {
                if let Some(st2) = s.streams.writables.get_mut(&stream_id) {
                    st2.writing = false;
                    st2.queue_total_size = (st2.queue_total_size - size).max(0.0);
                }
                c.reject_promise(w_res, call_res);
                c.drop_later(chunk);
                c.drop_later(w_res);
                start_erroring(s, c, stream_id, call_res);
                finish_erroring(s, c, stream_id);
                return;
            }
            let adopted = s.allocate_id();
            c.drop_later(adopted);
            c.adopt_promise(adopted, call_res);
            let ok = add_reaction(s, realm, move |s2, c2, _| {
                if let Some(st2) = s2.streams.writables.get_mut(&stream_id) {
                    st2.writing = false;
                    st2.queue_total_size = (st2.queue_total_size - size).max(0.0);
                }
                let u = s2.allocate_id();
                c2.drop_later(u);
                c2.new_undefined(u);
                c2.resolve_promise(w_res, u);
                c2.drop_later(chunk);
                c2.drop_later(w_res);
                if s2
                    .streams
                    .writables
                    .get(&stream_id)
                    .is_some_and(|st2| st2.status == WritableStatus::Erroring)
                {
                    finish_erroring(s2, c2, stream_id);
                } else {
                    update_backpressure(s2, c2, stream_id);
                    advance_queue(s2, c2, stream_id);
                }
            });
            let err = add_reaction(s, realm, move |s2, c2, e| {
                if let Some(st2) = s2.streams.writables.get_mut(&stream_id) {
                    st2.writing = false;
                    st2.queue_total_size = (st2.queue_total_size - size).max(0.0);
                }
                c2.reject_promise(w_res, e);
                c2.drop_later(chunk);
                c2.drop_later(w_res);
                start_erroring(s2, c2, stream_id, e);
                finish_erroring(s2, c2, stream_id);
            });
            c.then_promise(adopted, ok, err, true);
        }),
    );
}

pub(crate) fn perform_abort(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    stream_id: u64,
    reason_val: u64,
    out_prom: u64,
) {
    let Some(st) = session.streams.writables.get_mut(&stream_id) else {
        let u = session.allocate_id();
        let r = session.allocate_id();
        ctx.drop_later(u);
        ctx.drop_later(r);
        ctx.new_undefined(u);
        ctx.new_promise(out_prom, r);
        ctx.resolve_promise(r, u);
        return;
    };
    if st.status == WritableStatus::Closed {
        let u = session.allocate_id();
        let r = session.allocate_id();
        ctx.drop_later(u);
        ctx.drop_later(r);
        ctx.new_undefined(u);
        ctx.new_promise(out_prom, r);
        ctx.resolve_promise(r, u);
        return;
    }
    if st.status == WritableStatus::Errored {
        let e = st.stored_error;
        let r = session.allocate_id();
        ctx.drop_later(r);
        ctx.new_promise(out_prom, r);
        ctx.reject_promise(r, e);
        return;
    }
    let abort_res = session.allocate_id();
    let (signal_id, signal_val, on_abort, abort_fn, sink_val, realm) = {
        let Some(st) = session.streams.writables.get_mut(&stream_id) else {
            let u = session.allocate_id();
            let r = session.allocate_id();
            ctx.drop_later(u);
            ctx.drop_later(r);
            ctx.new_undefined(u);
            ctx.new_promise(out_prom, r);
            ctx.resolve_promise(r, u);
            return;
        };
        if st.status == WritableStatus::Closed {
            let u = session.allocate_id();
            let r = session.allocate_id();
            ctx.drop_later(u);
            ctx.drop_later(r);
            ctx.new_undefined(u);
            ctx.new_promise(out_prom, r);
            ctx.resolve_promise(r, u);
            return;
        }
        if st.status == WritableStatus::Errored {
            let e = st.stored_error;
            let r = session.allocate_id();
            ctx.drop_later(r);
            ctx.new_promise(out_prom, r);
            ctx.reject_promise(r, e);
            return;
        }
        st.pending_abort_prom = out_prom;
        st.pending_abort_res = abort_res;
        st.pending_abort_reason = reason_val;
        ctx.keep(reason_val);
        (
            st.signal_id,
            st.signal_val,
            st.on_abort.clone(),
            st.abort_fn,
            st.sink_val,
            st.realm,
        )
    };
    ctx.new_promise(out_prom, abort_res);
    ctx.store_internal(signal_val, reason_val);
    ctx.trigger_effect(signal_id);
    if start_erroring(session, ctx, stream_id, reason_val) {
        session.script.add_ref(reason_val);
    }
    finish_erroring(session, ctx, stream_id);
    if let Some(hook) = on_abort {
        if let Some(p) = hook(session, ctx, stream_id, reason_val) {
            ctx.adopt_promise(out_prom, p);
        }
        return;
    }
    if abort_fn != 0 {
        let call_res = session.allocate_id();
        ctx.drop_later(call_res);
        ctx.call(
            abort_fn,
            sink_val,
            call_res,
            vec![reason_val],
            Box::new(move |s, c, fb| {
                let _ = (s, c, fb, realm);
            }),
        );
    }
}

pub(crate) fn perform_close(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    stream_id: u64,
    out_prom: u64,
) {
    let resolver = session.allocate_id();
    let Some(st) = session.streams.writables.get_mut(&stream_id) else {
        let e = new_type_error(session, ctx, "Stream is gone");
        ctx.drop_later(e);
        ctx.drop_later(resolver);
        ctx.new_promise(out_prom, resolver);
        ctx.reject_promise(resolver, e);
        return;
    };
    if st.close_queued
        || st.status == WritableStatus::Closed
        || st.status == WritableStatus::Errored
    {
        let e = new_type_error(
            session,
            ctx,
            "WritableStream cannot be closed in current state",
        );
        ctx.drop_later(e);
        ctx.drop_later(resolver);
        ctx.new_promise(out_prom, resolver);
        ctx.reject_promise(resolver, e);
        return;
    }
    st.close_queued = true;
    ctx.new_promise(out_prom, resolver);
    st.queue.push_back(WriteRequest {
        chunk: 0,
        size: 0.0,
        is_close: true,
        resolver_id: resolver,
    });
    advance_queue(session, ctx, stream_id);
}

pub(crate) fn acquire_writer(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    stream_id: u64,
) -> Result<(u64, u32), &'static str> {
    let Some(st) = session.streams.writables.get_mut(&stream_id) else {
        return Err("Invalid WritableStream");
    };
    if st.locked() {
        return Err("WritableStream is locked");
    }
    let realm = st.realm;
    let (writer_id, brand) = insert_stream_obj(
        session,
        realm,
        "WritableStreamDefaultWriter",
        StreamObjKind::Writer,
    );
    let ready_p = session.allocate_id();
    let ready_r = session.allocate_id();
    let closed_p = session.allocate_id();
    let closed_r = session.allocate_id();
    ctx.new_promise(ready_p, ready_r);
    ctx.new_promise(closed_p, closed_r);
    let st = session.streams.writables.get_mut(&stream_id).unwrap();
    st.writer_id = Some(writer_id);
    st.ready_promise = ready_p;
    st.ready_resolver = ready_r;
    st.closed_promise = closed_p;
    st.closed_resolver = closed_r;
    match st.status {
        WritableStatus::Writable => {
            if !st.backpressure {
                let u = session.allocate_id();
                ctx.drop_later(u);
                ctx.new_undefined(u);
                ctx.resolve_promise(ready_r, u);
            }
        }
        WritableStatus::Closed => {
            let u = session.allocate_id();
            ctx.drop_later(u);
            ctx.new_undefined(u);
            ctx.resolve_promise(ready_r, u);
            ctx.resolve_promise(closed_r, u);
        }
        WritableStatus::Errored | WritableStatus::Erroring => {
            let e = st.stored_error;
            ctx.reject_promise(ready_r, e);
            ctx.mark_handled(ready_p);
            ctx.reject_promise(closed_r, e);
            ctx.mark_handled(closed_p);
        }
    }
    session.streams.writers.insert(writer_id, stream_id);
    Ok((writer_id, brand))
}

pub(crate) fn release_writer_lock(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    stream_id: u64,
    writer_id: u64,
) {
    let Some(st) = session.streams.writables.get_mut(&stream_id) else {
        return;
    };
    if st.writer_id != Some(writer_id) {
        return;
    }
    st.writer_id = None;
    let e = new_type_error(session, ctx, "Writer lock was released");
    ctx.drop_later(e);
    if let Some(st2) = session.streams.writables.get_mut(&stream_id)
        && st2.status == WritableStatus::Writable
    {
        if st2.backpressure && st2.ready_resolver != 0 {
            ctx.reject_promise(st2.ready_resolver, e);
            ctx.mark_handled(st2.ready_promise);
        }
        if st2.closed_resolver != 0 {
            ctx.reject_promise(st2.closed_resolver, e);
            ctx.mark_handled(st2.closed_promise);
        }
    }
}

pub(crate) fn write_chunk(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    stream_id: u64,
    chunk: u64,
    out_prom: u64,
) {
    let Some(st) = session.streams.writables.get(&stream_id) else {
        let e = new_type_error(session, ctx, "Stream is gone");
        let r = session.allocate_id();
        ctx.drop_later(e);
        ctx.drop_later(r);
        ctx.new_promise(out_prom, r);
        ctx.reject_promise(r, e);
        return;
    };
    if st.close_queued || st.status == WritableStatus::Closed {
        let e = new_type_error(session, ctx, "Cannot write to a closed or closing stream");
        let r = session.allocate_id();
        ctx.drop_later(e);
        ctx.drop_later(r);
        ctx.new_promise(out_prom, r);
        ctx.reject_promise(r, e);
        return;
    }
    if st.status == WritableStatus::Errored || st.status == WritableStatus::Erroring {
        let e = st.stored_error;
        let r = session.allocate_id();
        ctx.drop_later(r);
        ctx.new_promise(out_prom, r);
        ctx.reject_promise(r, e);
        return;
    }
    let size_fn = st.size_fn;
    let resolver = session.allocate_id();
    ctx.new_promise(out_prom, resolver);
    if size_fn == 0 {
        enqueue_write(session, ctx, stream_id, chunk, 1.0, resolver, out_prom);
        return;
    }
    let sz_res = session.allocate_id();
    let err_slot = session.allocate_id();
    ctx.drop_later(sz_res);
    ctx.drop_later(err_slot);
    ctx.call(
        size_fn,
        0,
        sz_res,
        vec![chunk],
        Box::new(move |s, c, fb| {
            if !fb.ok() {
                c.reject_promise(resolver, sz_res);
                start_erroring(s, c, stream_id, sz_res);
                return;
            }
            c.to_number(
                sz_res,
                err_slot,
                Box::new(move |s2, c2, fb2| {
                    if !fb2.ok() {
                        c2.reject_promise(resolver, err_slot);
                        start_erroring(s2, c2, stream_id, err_slot);
                        return;
                    }
                    if !fb2.number.is_finite() || fb2.number < 0.0 {
                        let e = s2.allocate_id();
                        c2.drop_later(e);
                        c2.new_range_error(e, "Chunk size must be a non-negative finite number");
                        c2.reject_promise(resolver, e);
                        start_erroring(s2, c2, stream_id, e);
                        return;
                    }
                    enqueue_write(s2, c2, stream_id, chunk, fb2.number, resolver, out_prom);
                }),
            );
        }),
    );
}

fn enqueue_write(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    stream_id: u64,
    chunk: u64,
    size: f64,
    resolver: u64,
    _promise: u64,
) {
    let Some(st) = session.streams.writables.get_mut(&stream_id) else {
        return;
    };
    ctx.keep(chunk);
    st.queue.push_back(WriteRequest {
        chunk,
        size,
        is_close: false,
        resolver_id: resolver,
    });
    st.queue_total_size += size;
    update_backpressure(session, ctx, stream_id);
    advance_queue(session, ctx, stream_id);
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
        ("WritableStream", "constructor") => {
            construct_writable(session, ctx, args);
            true
        }
        ("WritableStream", "locked") => {
            let locked = session
                .streams
                .writables
                .get(&receiver)
                .is_some_and(|s| s.locked());
            let v = session.allocate_id();
            ctx.drop_later(v);
            ctx.new_bool(v, locked);
            ctx.ret_val(v);
            true
        }
        ("WritableStream", "abort") => {
            if session
                .streams
                .writables
                .get(&receiver)
                .is_some_and(|s| s.locked())
            {
                ctx.throw_type_error("Cannot abort a locked WritableStream");
                return true;
            }
            let reason = args.first().copied().unwrap_or_else(|| {
                let u = session.allocate_id();
                ctx.drop_later(u);
                ctx.new_undefined(u);
                u
            });
            let prom = session.allocate_id();
            ctx.drop_later(prom);
            perform_abort(session, ctx, receiver, reason, prom);
            ctx.ret_val(prom);
            true
        }
        ("WritableStream", "close") => {
            if session
                .streams
                .writables
                .get(&receiver)
                .is_some_and(|s| s.locked())
            {
                ctx.throw_type_error("Cannot close a locked WritableStream");
                return true;
            }
            let prom = session.allocate_id();
            ctx.drop_later(prom);
            perform_close(session, ctx, receiver, prom);
            ctx.ret_val(prom);
            true
        }
        ("WritableStream", "getWriter") => {
            match acquire_writer(session, ctx, receiver) {
                Ok((id, brand)) => {
                    let v = session.allocate_id();
                    ctx.drop_later(v);
                    ctx.wrap_native(v, id, brand);
                    ctx.ret_val(v);
                }
                Err(msg) => ctx.throw_type_error(msg),
            }
            true
        }
        ("WritableStreamDefaultWriter", "constructor") => {
            let Some(&ws_arg) = args.first() else {
                ctx.throw_type_error("Missing stream argument");
                return true;
            };
            let ws_brand = *session.plan.classes.get("WritableStream").unwrap_or(&0);
            ctx.inspect(
                ws_arg,
                ws_brand,
                Box::new(move |s, c, fb| {
                    if !fb.ok() {
                        c.throw_type_error("Expected a WritableStream");
                        return;
                    }
                    match acquire_writer(s, c, fb.id) {
                        Ok((id, brand)) => c.ret_bind(id, brand),
                        Err(msg) => c.throw_type_error(msg),
                    }
                }),
            );
            true
        }
        ("WritableStreamDefaultWriter", "closed") => {
            let Some(&sid) = session.streams.writers.get(&receiver) else {
                ctx.throw_type_error("Invalid writer");
                return true;
            };
            let Some(st) = session.streams.writables.get(&sid) else {
                ctx.throw_type_error("Stream is gone");
                return true;
            };
            ctx.ret_val(st.closed_promise);
            true
        }
        ("WritableStreamDefaultWriter", "ready") => {
            let Some(&sid) = session.streams.writers.get(&receiver) else {
                ctx.throw_type_error("Invalid writer");
                return true;
            };
            let Some(st) = session.streams.writables.get(&sid) else {
                ctx.throw_type_error("Stream is gone");
                return true;
            };
            ctx.ret_val(st.ready_promise);
            true
        }
        ("WritableStreamDefaultWriter", "desiredSize") => {
            let Some(&sid) = session.streams.writers.get(&receiver) else {
                ctx.throw_type_error("Invalid writer");
                return true;
            };
            let desired = session
                .streams
                .writables
                .get(&sid)
                .filter(|s| s.writer_id == Some(receiver))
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
        ("WritableStreamDefaultWriter", "write") => {
            let Some(&sid) = session.streams.writers.get(&receiver) else {
                ctx.throw_type_error("Invalid writer");
                return true;
            };
            let attached = session
                .streams
                .writables
                .get(&sid)
                .is_some_and(|s| s.writer_id == Some(receiver));
            if !attached {
                ctx.throw_type_error("Writer lock was released");
                return true;
            }
            let chunk = args.first().copied().unwrap_or_else(|| {
                let u = session.allocate_id();
                ctx.new_undefined(u);
                u
            });
            let prom = session.allocate_id();
            ctx.drop_later(prom);
            write_chunk(session, ctx, sid, chunk, prom);
            ctx.ret_val(prom);
            true
        }
        ("WritableStreamDefaultWriter", "close") => {
            let Some(&sid) = session.streams.writers.get(&receiver) else {
                ctx.throw_type_error("Invalid writer");
                return true;
            };
            let attached = session
                .streams
                .writables
                .get(&sid)
                .is_some_and(|s| s.writer_id == Some(receiver));
            if !attached {
                ctx.throw_type_error("Writer lock was released");
                return true;
            }
            let prom = session.allocate_id();
            ctx.drop_later(prom);
            perform_close(session, ctx, sid, prom);
            ctx.ret_val(prom);
            true
        }
        ("WritableStreamDefaultWriter", "abort") => {
            let Some(&sid) = session.streams.writers.get(&receiver) else {
                ctx.throw_type_error("Invalid writer");
                return true;
            };
            let attached = session
                .streams
                .writables
                .get(&sid)
                .is_some_and(|s| s.writer_id == Some(receiver));
            if !attached {
                ctx.throw_type_error("Writer lock was released");
                return true;
            }
            let reason = args.first().copied().unwrap_or_else(|| {
                let u = session.allocate_id();
                ctx.drop_later(u);
                ctx.new_undefined(u);
                u
            });
            let prom = session.allocate_id();
            ctx.drop_later(prom);
            perform_abort(session, ctx, sid, reason, prom);
            ctx.ret_val(prom);
            true
        }
        ("WritableStreamDefaultWriter", "releaseLock") => {
            if let Some(&sid) = session.streams.writers.get(&receiver) {
                release_writer_lock(session, ctx, sid, receiver);
            }
            ctx.done();
            true
        }
        ("WritableStreamDefaultController", "signal") => {
            let Some(&sid) = session.streams.writable_controllers.get(&receiver) else {
                ctx.throw_type_error("Invalid controller");
                return true;
            };
            let Some(st) = session.streams.writables.get(&sid) else {
                ctx.throw_type_error("Stream is gone");
                return true;
            };
            ctx.ret_val(st.signal_val);
            true
        }
        ("WritableStreamDefaultController", "error") => {
            if let Some(&sid) = session.streams.writable_controllers.get(&receiver) {
                let err = args.first().copied().unwrap_or_else(|| {
                    let u = session.allocate_id();
                    ctx.new_undefined(u);
                    u
                });
                start_erroring(session, ctx, sid, err);
            }
            ctx.done();
            true
        }
        _ => false,
    }
}

fn construct_writable(session: &mut Session, ctx: &mut ScriptCtx, args: &[u64]) {
    let sink = args.first().copied();
    let strategy = args.get(1).copied();
    let realm = ctx.realm;
    if let Some(sink_val) = sink {
        ctx.inspect(
            sink_val,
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
                    c.throw_type_error("Underlying sink must be an object");
                    return;
                }
                let sv = if matches!(fb.js_type, JsType::Undefined | JsType::Null) {
                    0
                } else {
                    sink_val
                };
                read_sink(s, c, realm, sv, strategy);
            }),
        );
    } else {
        read_sink(session, ctx, realm, 0, strategy);
    }
}

fn read_sink(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    realm: u32,
    sink: u64,
    strategy: Option<u64>,
) {
    if sink == 0 {
        read_strategy(session, ctx, realm, 0, 0, 0, 0, 0, strategy);
        return;
    }
    let start_v = session.allocate_id();
    let write_v = session.allocate_id();
    let close_v = session.allocate_id();
    let abort_v = session.allocate_id();
    ctx.get_prop(
        sink,
        start_v,
        "start",
        Box::new(move |_s, c, fb| {
            if !fb.ok() {
                c.throw_val(start_v);
                return;
            }
            if fb.js_type != JsType::Undefined && !is_js_callable(fb.js_type) {
                c.throw_type_error("start must be a function");
                return;
            }
            let start_fn = if fb.js_type == JsType::Function {
                start_v
            } else {
                0
            };
            c.get_prop(
                sink,
                write_v,
                "write",
                Box::new(move |_s2, c2, fb2| {
                    if !fb2.ok() {
                        c2.throw_val(write_v);
                        return;
                    }
                    if fb2.js_type != JsType::Undefined && !is_js_callable(fb2.js_type) {
                        c2.throw_type_error("write must be a function");
                        return;
                    }
                    let write_fn = if fb2.js_type == JsType::Function {
                        write_v
                    } else {
                        0
                    };
                    c2.get_prop(
                        sink,
                        close_v,
                        "close",
                        Box::new(move |_s3, c3, fb3| {
                            if !fb3.ok() {
                                c3.throw_val(close_v);
                                return;
                            }
                            if fb3.js_type != JsType::Undefined && !is_js_callable(fb3.js_type) {
                                c3.throw_type_error("close must be a function");
                                return;
                            }
                            let close_fn = if fb3.js_type == JsType::Function {
                                close_v
                            } else {
                                0
                            };
                            c3.get_prop(
                                sink,
                                abort_v,
                                "abort",
                                Box::new(move |s4, c4, fb4| {
                                    if !fb4.ok() {
                                        c4.throw_val(abort_v);
                                        return;
                                    }
                                    if fb4.js_type != JsType::Undefined
                                        && !is_js_callable(fb4.js_type)
                                    {
                                        c4.throw_type_error("abort must be a function");
                                        return;
                                    }
                                    let abort_fn = if fb4.js_type == JsType::Function {
                                        abort_v
                                    } else {
                                        0
                                    };
                                    read_strategy(
                                        s4, c4, realm, sink, start_fn, write_fn, close_fn,
                                        abort_fn, strategy,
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
fn read_strategy(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    realm: u32,
    sink: u64,
    start_fn: u64,
    write_fn: u64,
    close_fn: u64,
    abort_fn: u64,
    strategy: Option<u64>,
) {
    let Some(strat_val) = strategy else {
        finish_construct(
            session, ctx, realm, sink, start_fn, write_fn, close_fn, abort_fn, 0, 1.0,
        );
        return;
    };
    ctx.inspect(
        strat_val,
        ABSENT,
        Box::new(move |s, c, fb| {
            if matches!(fb.js_type, JsType::Undefined | JsType::Null) {
                finish_construct(
                    s, c, realm, sink, start_fn, write_fn, close_fn, abort_fn, 0, 1.0,
                );
                return;
            }
            let size_v = s.allocate_id();
            let hwm_v = s.allocate_id();
            c.drop_later(hwm_v);
            c.get_prop(
                strat_val,
                size_v,
                "size",
                Box::new(move |_s2, c2, fb2| {
                    if !fb2.ok() {
                        c2.throw_val(size_v);
                        return;
                    }
                    if fb2.js_type != JsType::Undefined && !is_js_callable(fb2.js_type) {
                        c2.throw_type_error("strategy.size must be a function");
                        return;
                    }
                    let size_fn = if fb2.js_type == JsType::Function {
                        size_v
                    } else {
                        0
                    };
                    c2.get_prop(
                        strat_val,
                        hwm_v,
                        "highWaterMark",
                        Box::new(move |s3, c3, fb3| {
                            if !fb3.ok() {
                                c3.throw_val(hwm_v);
                                return;
                            }
                            if fb3.js_type == JsType::Undefined {
                                finish_construct(
                                    s3, c3, realm, sink, start_fn, write_fn, close_fn, abort_fn,
                                    size_fn, 1.0,
                                );
                                return;
                            }
                            let err_slot = s3.allocate_id();
                            c3.drop_later(err_slot);
                            c3.to_number(
                                hwm_v,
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
                                        s4, c4, realm, sink, start_fn, write_fn, close_fn,
                                        abort_fn, size_fn, fb4.number,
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
    sink: u64,
    start_fn: u64,
    write_fn: u64,
    close_fn: u64,
    abort_fn: u64,
    size_fn: u64,
    high_water_mark: f64,
) {
    let (stream_id, stream_brand) =
        insert_stream_obj(session, realm, "WritableStream", StreamObjKind::Writable);
    let (ctrl_id, ctrl_brand) = insert_stream_obj(
        session,
        realm,
        "WritableStreamDefaultController",
        StreamObjKind::WritableController,
    );
    let signal_id = abort::create_signal(session);
    let signal_brand = *session.plan.classes.get("AbortSignal").unwrap_or(&0);
    let ctrl_val = session.allocate_id();
    let signal_val = session.allocate_id();
    ctx.wrap_native(ctrl_val, ctrl_id, ctrl_brand);
    ctx.wrap_native(signal_val, signal_id, signal_brand);
    let state = WritableState {
        realm,
        status: WritableStatus::Writable,
        started: false,
        writing: false,
        close_queued: false,
        backpressure: high_water_mark <= 0.0,
        queue: VecDeque::new(),
        queue_total_size: 0.0,
        high_water_mark,
        ctrl_id,
        ctrl_val,
        signal_id,
        signal_val,
        writer_id: None,
        ready_promise: 0,
        ready_resolver: 0,
        closed_promise: 0,
        closed_resolver: 0,
        stored_error: 0,
        pending_abort_prom: 0,
        pending_abort_res: 0,
        pending_abort_reason: 0,
        pending_close_res: 0,
        sink_val: sink,
        write_fn,
        close_fn,
        abort_fn,
        size_fn,
        on_write: None,
        on_close: None,
        on_abort: None,
    };
    ctx.keep(sink);
    session
        .streams
        .writable_controllers
        .insert(ctrl_id, stream_id);
    session.streams.writables.insert(stream_id, state);
    if start_fn == 0 {
        if let Some(st) = session.streams.writables.get_mut(&stream_id) {
            st.started = true;
        }
        ctx.ret_bind(stream_id, stream_brand);
        return;
    }
    let start_res = session.allocate_id();
    let prom_val = session.allocate_id();
    ctx.drop_later(start_res);
    ctx.drop_later(prom_val);
    ctx.call(
        start_fn,
        sink,
        start_res,
        vec![ctrl_val],
        Box::new(move |s, c, fb| {
            if !fb.ok() {
                c.throw_val(start_res);
                return;
            }
            c.adopt_promise(prom_val, start_res);
            let ok = add_reaction(s, realm, move |s2, c2, _| {
                if let Some(st) = s2.streams.writables.get_mut(&stream_id) {
                    st.started = true;
                }
                advance_queue(s2, c2, stream_id);
            });
            let err = add_reaction(s, realm, move |s2, c2, e| {
                start_erroring(s2, c2, stream_id, e);
            });
            c.then_promise(prom_val, ok, err, true);
            c.ret_bind(stream_id, stream_brand);
        }),
    );
}
