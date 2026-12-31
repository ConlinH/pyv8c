//! `ReadableStream.prototype.pipeTo` and `ReadableStream.prototype.pipeThrough`.
use super::{add_reaction, new_type_error, readable, writable};
use crate::api::events::abort;
use crate::bridge::script_ops::{JsType, ScriptCtx};
use crate::runtime::session::Session;

pub(crate) struct PipeState {
    pub(crate) realm: u32,
    pub(crate) source_id: u64,
    pub(crate) reader_id: u64,
    pub(crate) dest_id: u64,
    pub(crate) writer_id: u64,
    pub(crate) prevent_close: bool,
    pub(crate) prevent_abort: bool,
    pub(crate) prevent_cancel: bool,
    pub(crate) signal_id: Option<u64>,
    pub(crate) signal_val: u64,
    pub(crate) ticket: u64,
    pub(crate) abort_res: u64,
    pub(crate) resolver_id: u64,
    #[allow(dead_code)]
    pub(crate) promise_id: u64,
    pub(crate) shutting_down: bool,
}

pub(crate) fn enter(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    member: &str,
    receiver: u64,
    args: &[u64],
) -> bool {
    match member {
        "pipeTo" => {
            let Some(&dest_val) = args.first() else {
                ctx.throw_type_error("Missing destination WritableStream");
                return true;
            };
            let opts_val = args.get(1).copied();
            let ws_brand = *session.plan.classes.get("WritableStream").unwrap_or(&0);
            ctx.inspect(
                dest_val,
                ws_brand,
                Box::new(move |_s, c, fb| {
                    if !fb.ok() {
                        c.throw_type_error("Destination must be a WritableStream");
                        return;
                    }
                    let dest_id = fb.id;
                    read_pipe_options(
                        _s,
                        c,
                        opts_val,
                        Box::new(move |s2, c2, pc, pa, pcan, sig_id, sig_val| {
                            let prom = s2.allocate_id();
                            c2.drop_later(prom);
                            pipe_to_start(
                                s2, c2, receiver, dest_id, pc, pa, pcan, sig_id, sig_val, prom,
                            );
                            c2.ret_val(prom);
                        }),
                    );
                }),
            );
            true
        }
        "pipeThrough" => {
            let Some(&pair_val) = args.first() else {
                ctx.throw_type_error("Missing transform argument");
                return true;
            };
            let opts_val = args.get(1).copied();
            let r_val = session.allocate_id();
            let w_val = session.allocate_id();
            ctx.drop_later(w_val);
            let rs_brand = *session.plan.classes.get("ReadableStream").unwrap_or(&0);
            let ws_brand = *session.plan.classes.get("WritableStream").unwrap_or(&0);
            ctx.get_prop(
                pair_val,
                r_val,
                "readable",
                Box::new(move |_s, c, fb| {
                    if !fb.ok() {
                        c.throw_val(r_val);
                        return;
                    }
                    c.inspect(
                        r_val,
                        rs_brand,
                        Box::new(move |_s2, c2, fbr| {
                            if !fbr.ok() {
                                c2.throw_type_error("transform.readable must be a ReadableStream");
                                return;
                            }
                            c2.get_prop(
                                pair_val,
                                w_val,
                                "writable",
                                Box::new(move |_s3, c3, fbw| {
                                    if !fbw.ok() {
                                        c3.throw_val(w_val);
                                        return;
                                    }
                                    c3.inspect(
                                        w_val,
                                        ws_brand,
                                        Box::new(move |s4, c4, fbw2| {
                                            if !fbw2.ok() {
                                                c4.throw_type_error(
                                                    "transform.writable must be a WritableStream",
                                                );
                                                return;
                                            }
                                            let dest_id = fbw2.id;
                                            read_pipe_options(
                                                s4,
                                                c4,
                                                opts_val,
                                                Box::new(
                                                    move |s5, c5, pc, pa, pcan, sig_id, sig_val| {
                                                        let prom = s5.allocate_id();
                                                        c5.drop_later(prom);
                                                        pipe_to_start(
                                                            s5, c5, receiver, dest_id, pc, pa,
                                                            pcan, sig_id, sig_val, prom,
                                                        );
                                                        c5.mark_handled(prom);
                                                        c5.ret_val(r_val);
                                                    },
                                                ),
                                            );
                                        }),
                                    );
                                }),
                            );
                        }),
                    );
                }),
            );
            true
        }
        _ => false,
    }
}

type OptsCont = Box<dyn FnOnce(&mut Session, &mut ScriptCtx, bool, bool, bool, Option<u64>, u64)>;

fn read_pipe_options(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    opts_val: Option<u64>,
    done: OptsCont,
) {
    let Some(ov) = opts_val else {
        done(session, ctx, false, false, false, None, 0);
        return;
    };
    let pc_v = session.allocate_id();
    let pa_v = session.allocate_id();
    let pcan_v = session.allocate_id();
    let sig_v = session.allocate_id();
    ctx.drop_later(pc_v);
    ctx.drop_later(pa_v);
    ctx.drop_later(pcan_v);
    ctx.get_prop(
        ov,
        pc_v,
        "preventClose",
        Box::new(move |_s, c, fb| {
            if !fb.ok() {
                c.throw_val(pc_v);
                return;
            }
            c.to_boolean(
                pc_v,
                Box::new(move |_s2, c2, fb_pc| {
                    let pc = fb_pc.flag_bool();
                    c2.get_prop(
                        ov,
                        pa_v,
                        "preventAbort",
                        Box::new(move |_s3, c3, fb3| {
                            if !fb3.ok() {
                                c3.throw_val(pa_v);
                                return;
                            }
                            c3.to_boolean(
                                pa_v,
                                Box::new(move |_s4, c4, fb_pa| {
                                    let pa = fb_pa.flag_bool();
                                    c4.get_prop(
                                        ov,
                                        pcan_v,
                                        "preventCancel",
                                        Box::new(move |_s5, c5, fb5| {
                                            if !fb5.ok() {
                                                c5.throw_val(pcan_v);
                                                return;
                                            }
                                            c5.to_boolean(
                                                pcan_v,
                                                Box::new(move |_s6, c6, fb_pcan| {
                                                    let pcan = fb_pcan.flag_bool();
                                                    c6.get_prop(
                                                        ov,
                                                        sig_v,
                                                        "signal",
                                                        Box::new(move |s7, c7, fb7| {
                                                            if !fb7.ok() {
                                                                c7.throw_val(sig_v);
                                                                return;
                                                            }
                                                            if fb7.js_type == JsType::Undefined {
                                                                done(s7, c7, pc, pa, pcan, None, 0);
                                                                return;
                                                            }
                                                            let ab_brand = *s7
                                                                .plan
                                                                .classes
                                                                .get("AbortSignal")
                                                                .unwrap_or(&0);
                                                            c7.inspect(
                                                                sig_v,
                                                                ab_brand,
                                                                Box::new(move |s8, c8, fbs| {
                                                                    if !fbs.ok() {
                                                                        c8.throw_type_error(
                                                                            "signal must be an AbortSignal",
                                                                        );
                                                                        return;
                                                                    }
                                                                    done(
                                                                        s8,
                                                                        c8,
                                                                        pc,
                                                                        pa,
                                                                        pcan,
                                                                        Some(fbs.id),
                                                                        sig_v,
                                                                    );
                                                                }),
                                                            );
                                                        }),
                                                    );
                                                }),
                                            );
                                        }),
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
fn pipe_to_start(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    source_id: u64,
    dest_id: u64,
    prevent_close: bool,
    prevent_abort: bool,
    prevent_cancel: bool,
    signal_id: Option<u64>,
    signal_val: u64,
    out_prom: u64,
) {
    let resolver = session.allocate_id();
    ctx.new_promise(out_prom, resolver);
    let Ok((reader_id, _)) = readable::acquire_default_reader(session, ctx, source_id) else {
        let e = new_type_error(session, ctx, "ReadableStream is locked");
        ctx.drop_later(e);
        ctx.reject_promise(resolver, e);
        return;
    };
    let Ok((writer_id, _)) = writable::acquire_writer(session, ctx, dest_id) else {
        readable::release_reader_lock(session, ctx, source_id, reader_id);
        let e = new_type_error(session, ctx, "WritableStream is locked");
        ctx.drop_later(e);
        ctx.reject_promise(resolver, e);
        return;
    };
    let realm = ctx.realm;
    let pipe_id = session.allocate_id();
    let (ticket, abort_res, abort_prom) = if let Some(sig) = signal_id {
        if abort::aborted(session, sig) {
            let reason = session.allocate_id();
            ctx.drop_later(reason);
            ctx.read_internal(signal_val, reason);
            if !prevent_abort {
                let ap = session.allocate_id();
                ctx.drop_later(ap);
                writable::perform_abort(session, ctx, dest_id, reason, ap);
            }
            if !prevent_cancel {
                let cp = session.allocate_id();
                ctx.drop_later(cp);
                readable::perform_cancel(session, ctx, source_id, reason, cp);
            }
            readable::release_reader_lock(session, ctx, source_id, reader_id);
            writable::release_writer_lock(session, ctx, dest_id, writer_id);
            ctx.reject_promise(resolver, reason);
            return;
        }
        let t = session.allocate_id();
        let ap = session.allocate_id();
        let ar = session.allocate_id();
        ctx.new_promise(ap, ar);
        ctx.keep(signal_val);
        abort::watch_ticket(session, sig, realm, t);
        ctx.register_resolver(ar, t);
        (t, ar, ap)
    } else {
        (0, 0, 0)
    };
    session.streams.pipes.insert(
        pipe_id,
        PipeState {
            realm,
            source_id,
            reader_id,
            dest_id,
            writer_id,
            prevent_close,
            prevent_abort,
            prevent_cancel,
            signal_id,
            signal_val: if signal_id.is_some() { signal_val } else { 0 },
            ticket,
            abort_res,
            resolver_id: resolver,
            promise_id: out_prom,
            shutting_down: false,
        },
    );
    if abort_prom != 0 {
        let on_abort = add_reaction(session, realm, move |s, c, reason| {
            abort_pipe(s, c, pipe_id, reason);
        });
        ctx.then_promise(abort_prom, 0, on_abort, true);
        ctx.drop_later(abort_prom);
    }
    pump(session, ctx, pipe_id);
}

fn abort_pipe(session: &mut Session, ctx: &mut ScriptCtx, pipe_id: u64, reason: u64) {
    let Some(mut pipe) = session.streams.pipes.remove(&pipe_id) else {
        return;
    };
    if pipe.shutting_down {
        return;
    }
    pipe.shutting_down = true;
    if let Some(sig) = pipe.signal_id {
        abort::unwatch_ticket(session, sig, pipe.realm, pipe.ticket);
        ctx.unregister_resolver(pipe.ticket);
        ctx.drop_later(pipe.abort_res);
        ctx.drop_later(pipe.signal_val);
    }
    if !pipe.prevent_abort {
        let ap = session.allocate_id();
        ctx.drop_later(ap);
        writable::perform_abort(session, ctx, pipe.dest_id, reason, ap);
    }
    if !pipe.prevent_cancel {
        let cp = session.allocate_id();
        ctx.drop_later(cp);
        readable::perform_cancel(session, ctx, pipe.source_id, reason, cp);
    }
    readable::release_reader_lock(session, ctx, pipe.source_id, pipe.reader_id);
    writable::release_writer_lock(session, ctx, pipe.dest_id, pipe.writer_id);
    ctx.reject_promise(pipe.resolver_id, reason);
    ctx.drop_later(pipe.resolver_id);
}

fn finish_pipe(session: &mut Session, ctx: &mut ScriptCtx, pipe_id: u64, err: Option<u64>) {
    let Some(mut pipe) = session.streams.pipes.remove(&pipe_id) else {
        return;
    };
    if pipe.shutting_down {
        return;
    }
    pipe.shutting_down = true;
    if let Some(sig) = pipe.signal_id {
        abort::unwatch_ticket(session, sig, pipe.realm, pipe.ticket);
        ctx.unregister_resolver(pipe.ticket);
        ctx.drop_later(pipe.abort_res);
        ctx.drop_later(pipe.signal_val);
    }
    readable::release_reader_lock(session, ctx, pipe.source_id, pipe.reader_id);
    writable::release_writer_lock(session, ctx, pipe.dest_id, pipe.writer_id);
    if let Some(e) = err {
        ctx.reject_promise(pipe.resolver_id, e);
    } else {
        let u = session.allocate_id();
        ctx.drop_later(u);
        ctx.new_undefined(u);
        ctx.resolve_promise(pipe.resolver_id, u);
    }
    ctx.drop_later(pipe.resolver_id);
}

fn pump(session: &mut Session, ctx: &mut ScriptCtx, pipe_id: u64) {
    let (realm, source_id, dest_id, prevent_close, prevent_abort, prevent_cancel, signal_id) = {
        let Some(p) = session.streams.pipes.get(&pipe_id) else {
            return;
        };
        if p.shutting_down {
            return;
        }
        (
            p.realm,
            p.source_id,
            p.dest_id,
            p.prevent_close,
            p.prevent_abort,
            p.prevent_cancel,
            p.signal_id,
        )
    };
    if let Some(sig) = signal_id
        && abort::aborted(session, sig)
    {
        finish_pipe(session, ctx, pipe_id, None);
        return;
    }
    let ready_prom = session
        .streams
        .writables
        .get(&dest_id)
        .map_or(0, |w| w.ready_promise);
    if ready_prom == 0 {
        finish_pipe(session, ctx, pipe_id, None);
        return;
    }
    let ok_ready = add_reaction(session, realm, move |s, c, _| {
        let rp = s.allocate_id();
        c.drop_later(rp);
        readable::read_default(s, c, source_id, rp);
        let ok_read = add_reaction(s, realm, move |s2, c2, res_obj| {
            let done_v = s2.allocate_id();
            let val_v = s2.allocate_id();
            c2.drop_later(done_v);
            c2.get_prop(
                res_obj,
                done_v,
                "done",
                Box::new(move |s3, c3, fb| {
                    if fb.ok() && fb.flag_bool() {
                        if prevent_close {
                            finish_pipe(s3, c3, pipe_id, None);
                            return;
                        }
                        let cp = s3.allocate_id();
                        c3.drop_later(cp);
                        writable::perform_close(s3, c3, dest_id, cp);
                        let ok_c = add_reaction(s3, realm, move |s4, c4, _| {
                            finish_pipe(s4, c4, pipe_id, None);
                        });
                        let err_c = add_reaction(s3, realm, move |s4, c4, e| {
                            finish_pipe(s4, c4, pipe_id, Some(e));
                        });
                        c3.then_promise(cp, ok_c, err_c, true);
                        return;
                    }
                    c3.get_prop(
                        res_obj,
                        val_v,
                        "value",
                        Box::new(move |s4, c4, _| {
                            let wp = s4.allocate_id();
                            c4.drop_later(wp);
                            writable::write_chunk(s4, c4, dest_id, val_v, wp);
                            let ok_w = add_reaction(s4, realm, move |s5, c5, _| {
                                pump(s5, c5, pipe_id);
                            });
                            let err_w = add_reaction(s4, realm, move |s5, c5, e| {
                                if !prevent_cancel {
                                    let cp = s5.allocate_id();
                                    c5.drop_later(cp);
                                    readable::perform_cancel(s5, c5, source_id, e, cp);
                                }
                                finish_pipe(s5, c5, pipe_id, Some(e));
                            });
                            c4.then_promise(wp, ok_w, err_w, true);
                        }),
                    );
                }),
            );
        });
        let err_read = add_reaction(s, realm, move |s2, c2, e| {
            if !prevent_abort {
                let ap = s2.allocate_id();
                c2.drop_later(ap);
                writable::perform_abort(s2, c2, dest_id, e, ap);
            }
            finish_pipe(s2, c2, pipe_id, Some(e));
        });
        c.then_promise(rp, ok_read, err_read, true);
    });
    let err_ready = add_reaction(session, realm, move |s, c, e| {
        if !prevent_cancel {
            let cp = s.allocate_id();
            c.drop_later(cp);
            readable::perform_cancel(s, c, source_id, e, cp);
        }
        finish_pipe(s, c, pipe_id, Some(e));
    });
    ctx.then_promise(ready_prom, ok_ready, err_ready, true);
}
