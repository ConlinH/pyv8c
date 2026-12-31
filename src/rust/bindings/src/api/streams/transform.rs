//! TransformStream, TransformStreamDefaultController, ByteLengthQueuingStrategy,
//! and CountQueuingStrategy.
use super::{
    StreamObjKind, add_callback, add_reaction, insert_stream_obj, is_js_callable, new_type_error,
    readable::{self, CancelHook, PullHook, ReadableStatus},
    writable::{self, AbortHook, CloseHook, WriteHook},
};
use crate::bridge::script_ops::{ABSENT, JsType, ScriptCtx, ScriptEngine};
use crate::runtime::session::Session;
use std::rc::Rc;

pub(crate) type TransformHook = Rc<dyn Fn(&mut Session, &mut ScriptCtx, u64, u64) -> Option<u64>>;
pub(crate) type FlushHook = Rc<dyn Fn(&mut Session, &mut ScriptCtx, u64) -> Option<u64>>;

pub(crate) struct TransformState {
    #[allow(dead_code)]
    pub(crate) realm: u32,
    pub(crate) readable_id: u64,
    pub(crate) readable_val: u64,
    pub(crate) writable_id: u64,
    pub(crate) writable_val: u64,
    #[allow(dead_code)]
    pub(crate) ctrl_id: u64,
    pub(crate) ctrl_val: u64,
    pub(crate) transformer_val: u64,
    pub(crate) transform_fn: u64,
    pub(crate) flush_fn: u64,
    pub(crate) cancel_fn: u64,
    pub(crate) backpressure: bool,
    pub(crate) backpressure_res: u64,
    pub(crate) backpressure_prom: u64,
    pub(crate) terminated: bool,
}

impl TransformState {
    pub(crate) fn drop_values(self, realm: u32, script: &mut ScriptEngine) {
        script.queue_drop(realm, self.readable_val);
        script.queue_drop(realm, self.writable_val);
        script.queue_drop(realm, self.ctrl_val);
        script.queue_drop(realm, self.transformer_val);
        script.queue_drop(realm, self.transform_fn);
        script.queue_drop(realm, self.flush_fn);
        script.queue_drop(realm, self.cancel_fn);
        script.queue_drop(realm, self.backpressure_res);
        script.queue_drop(realm, self.backpressure_prom);
    }
}

pub(crate) struct StrategyState {
    pub(crate) high_water_mark: f64,
    #[allow(dead_code)]
    pub(crate) is_byte_length: bool,
}

fn set_backpressure(session: &mut Session, ctx: &mut ScriptCtx, tid: u64, backpressure: bool) {
    let (old_res, old_prom, need_new) = {
        let Some(tr) = session.streams.transforms.get_mut(&tid) else {
            return;
        };
        if tr.backpressure == backpressure {
            return;
        }
        tr.backpressure = backpressure;
        if !backpressure && tr.backpressure_res != 0 {
            let r = tr.backpressure_res;
            let p = tr.backpressure_prom;
            tr.backpressure_res = 0;
            tr.backpressure_prom = 0;
            (r, p, false)
        } else if backpressure && tr.backpressure_res == 0 {
            (0, 0, true)
        } else {
            (0, 0, false)
        }
    };
    if old_res != 0 {
        let u = session.allocate_id();
        ctx.drop_later(u);
        ctx.new_undefined(u);
        ctx.resolve_promise(old_res, u);
        ctx.drop_later(old_res);
        ctx.drop_later(old_prom);
    } else if need_new {
        let p = session.allocate_id();
        let r = session.allocate_id();
        ctx.new_promise(p, r);
        if let Some(tr) = session.streams.transforms.get_mut(&tid) {
            tr.backpressure_prom = p;
            tr.backpressure_res = r;
        }
    }
}

pub(crate) fn enqueue_readable(session: &mut Session, ctx: &mut ScriptCtx, tid: u64, chunk: u64) {
    let Some(tr) = session.streams.transforms.get(&tid) else {
        return;
    };
    let rid = tr.readable_id;
    let size_fn = session.streams.readables.get(&rid).map_or(0, |r| r.size_fn);
    if size_fn == 0 {
        readable::enqueue_value(session, ctx, rid, chunk, 1.0);
        let bp = session
            .streams
            .readables
            .get(&rid)
            .and_then(|r| r.desired_size())
            .is_some_and(|d| d <= 0.0);
        set_backpressure(session, ctx, tid, bp);
        return;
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
                error_both(s, c, tid, res);
                c.throw_val(res);
                return;
            }
            c.to_number(
                res,
                err_slot,
                Box::new(move |s2, c2, fb2| {
                    if !fb2.ok() {
                        error_both(s2, c2, tid, err_slot);
                        c2.throw_val(err_slot);
                        return;
                    }
                    if !fb2.number.is_finite() || fb2.number < 0.0 {
                        let e = s2.allocate_id();
                        c2.new_range_error(e, "Chunk size must be non-negative finite");
                        error_both(s2, c2, tid, e);
                        c2.throw_val(e);
                        return;
                    }
                    readable::enqueue_value(s2, c2, rid, chunk, fb2.number);
                    let bp = s2
                        .streams
                        .readables
                        .get(&rid)
                        .and_then(|r| r.desired_size())
                        .is_some_and(|d| d <= 0.0);
                    set_backpressure(s2, c2, tid, bp);
                }),
            );
        }),
    );
}

pub(crate) fn error_both(session: &mut Session, ctx: &mut ScriptCtx, tid: u64, err: u64) {
    let Some(tr) = session.streams.transforms.get(&tid) else {
        return;
    };
    let rid = tr.readable_id;
    let wid = tr.writable_id;
    let r_kept = readable::error_stream(session, ctx, rid, err);
    let w_kept = writable::start_erroring(session, ctx, wid, err);
    if r_kept && w_kept {
        session.script.add_ref(err);
    }
    writable::finish_erroring(session, ctx, wid);
    set_backpressure(session, ctx, tid, false);
}

pub(crate) fn terminate_transform(session: &mut Session, ctx: &mut ScriptCtx, tid: u64) {
    let Some(tr) = session.streams.transforms.get_mut(&tid) else {
        return;
    };
    tr.terminated = true;
    let rid = tr.readable_id;
    let wid = tr.writable_id;
    readable::close_stream(session, ctx, rid);
    let e = new_type_error(session, ctx, "TransformStream terminated");
    writable::start_erroring(session, ctx, wid, e);
    writable::finish_erroring(session, ctx, wid);
}

/// Create a Rust-backed TransformStream pair (used by TextEncoderStream,
/// TextDecoderStream, CompressionStream, DecompressionStream).
pub(crate) fn create_builtin_pair(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    realm: u32,
    on_transform: TransformHook,
    on_flush: FlushHook,
) -> (u64, u64, u64) {
    let (tid, _) = insert_stream_obj(session, realm, "TransformStream", StreamObjKind::Transform);
    let (ctrl_id, ctrl_brand) = insert_stream_obj(
        session,
        realm,
        "TransformStreamDefaultController",
        StreamObjKind::TransformController,
    );
    let ctrl_val = session.allocate_id();
    ctx.wrap_native(ctrl_val, ctrl_id, ctrl_brand);
    let pull_hook: PullHook = Rc::new(move |s, c, _| {
        set_backpressure(s, c, tid, false);
    });
    let cancel_hook: CancelHook = Rc::new(move |s, c, _, reason| {
        if let Some(tr) = s.streams.transforms.get(&tid) {
            let wid = tr.writable_id;
            writable::start_erroring(s, c, wid, reason);
            writable::finish_erroring(s, c, wid);
        }
        None
    });
    let (rid, r_val) = readable::create_internal(
        session,
        ctx,
        realm,
        false,
        0.0,
        0,
        Some(pull_hook),
        Some(cancel_hook),
    );
    let write_hook: WriteHook = Rc::new(move |s, c, _, chunk| on_transform(s, c, rid, chunk));
    let close_hook: CloseHook = Rc::new(move |s, c, _| {
        let p = on_flush(s, c, rid);
        if let Some(prom) = p {
            let out_p = s.allocate_id();
            let out_r = s.allocate_id();
            c.new_promise(out_p, out_r);
            let ok = add_reaction(s, realm, move |s2, c2, _| {
                readable::close_stream(s2, c2, rid);
                let u = s2.allocate_id();
                c2.drop_later(u);
                c2.new_undefined(u);
                c2.resolve_promise(out_r, u);
                c2.drop_later(out_r);
            });
            let err = add_reaction(s, realm, move |s2, c2, e| {
                readable::error_stream(s2, c2, rid, e);
                c2.reject_promise(out_r, e);
                c2.drop_later(out_r);
            });
            c.then_promise(prom, ok, err, true);
            Some(out_p)
        } else {
            readable::close_stream(s, c, rid);
            None
        }
    });
    let abort_hook: AbortHook = Rc::new(move |s, c, _, reason| {
        readable::error_stream(s, c, rid, reason);
        None
    });
    let (wid, w_val) = writable::create_internal(
        session,
        ctx,
        realm,
        1.0,
        0,
        Some(write_hook),
        Some(close_hook),
        Some(abort_hook),
    );
    session.streams.transform_controllers.insert(ctrl_id, tid);
    session.streams.transforms.insert(
        tid,
        TransformState {
            realm,
            readable_id: rid,
            readable_val: r_val,
            writable_id: wid,
            writable_val: w_val,
            ctrl_id,
            ctrl_val,
            transformer_val: 0,
            transform_fn: 0,
            flush_fn: 0,
            cancel_fn: 0,
            backpressure: false,
            backpressure_res: 0,
            backpressure_prom: 0,
            terminated: false,
        },
    );
    (tid, r_val, w_val)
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
        ("ByteLengthQueuingStrategy" | "CountQueuingStrategy", "constructor") => {
            let is_byte = owner == "ByteLengthQueuingStrategy";
            let Some(&init_val) = args.first() else {
                ctx.throw_type_error("1 argument required");
                return true;
            };
            ctx.inspect(
                init_val,
                ABSENT,
                Box::new(move |s, c, fb| {
                    if !matches!(
                        fb.js_type,
                        JsType::Object | JsType::Function | JsType::Native
                    ) {
                        c.throw_type_error("Argument must be an object");
                        return;
                    }
                    let hwm_v = s.allocate_id();
                    c.drop_later(hwm_v);
                    c.get_prop(
                        init_val,
                        hwm_v,
                        "highWaterMark",
                        Box::new(move |s2, c2, fb2| {
                            if !fb2.ok() {
                                c2.throw_val(hwm_v);
                                return;
                            }
                            if fb2.js_type == JsType::Undefined {
                                c2.throw_type_error("Required member 'highWaterMark' is undefined");
                                return;
                            }
                            let err_slot = s2.allocate_id();
                            c2.drop_later(err_slot);
                            c2.to_number(
                                hwm_v,
                                err_slot,
                                Box::new(move |s3, c3, fb3| {
                                    if !fb3.ok() {
                                        c3.throw_val(err_slot);
                                        return;
                                    }
                                    let (kind, owner_name) = if is_byte {
                                        (
                                            StreamObjKind::ByteLengthStrategy,
                                            "ByteLengthQueuingStrategy",
                                        )
                                    } else {
                                        (StreamObjKind::CountStrategy, "CountQueuingStrategy")
                                    };
                                    let (id, brand) =
                                        insert_stream_obj(s3, c3.realm, owner_name, kind);
                                    s3.streams.strategies.insert(
                                        id,
                                        StrategyState {
                                            high_water_mark: fb3.number,
                                            is_byte_length: is_byte,
                                        },
                                    );
                                    c3.ret_bind(id, brand);
                                }),
                            );
                        }),
                    );
                }),
            );
            true
        }
        ("ByteLengthQueuingStrategy" | "CountQueuingStrategy", "highWaterMark") => {
            let hwm = session
                .streams
                .strategies
                .get(&receiver)
                .map_or(f64::NAN, |s| s.high_water_mark);
            let v = session.allocate_id();
            ctx.drop_later(v);
            ctx.new_number(v, hwm);
            ctx.ret_val(v);
            true
        }
        ("ByteLengthQueuingStrategy" | "CountQueuingStrategy", "size") => {
            let is_byte = owner == "ByteLengthQueuingStrategy";
            let realm = ctx.realm;
            let cached = if is_byte {
                session.streams.byte_len_size_fn.get(&realm).copied()
            } else {
                session.streams.count_size_fn.get(&realm).copied()
            };
            if let Some((fn_val, _)) = cached {
                ctx.ret_val(fn_val);
                return true;
            }
            let fn_val = session.allocate_id();
            let cb_id = if is_byte {
                add_callback(session, realm, |s, c, _this, args| {
                    let Some(&chunk) = args.first() else {
                        c.throw_type_error("1 argument required");
                        return;
                    };
                    let bl = s.allocate_id();
                    c.drop_later(bl);
                    c.get_prop(
                        chunk,
                        bl,
                        "byteLength",
                        Box::new(move |_, c2, fb| {
                            if !fb.ok() {
                                c2.throw_val(bl);
                            } else {
                                c2.ret_val(bl);
                            }
                        }),
                    );
                })
            } else {
                add_callback(session, realm, |s, c, _this, _args| {
                    let one = s.allocate_id();
                    c.drop_later(one);
                    c.new_number(one, 1.0);
                    c.ret_val(one);
                })
            };
            ctx.new_function(fn_val, cb_id, u32::from(is_byte), "size", false);
            if is_byte {
                session
                    .streams
                    .byte_len_size_fn
                    .insert(realm, (fn_val, cb_id));
            } else {
                session.streams.count_size_fn.insert(realm, (fn_val, cb_id));
            }
            ctx.ret_val(fn_val);
            true
        }
        ("TransformStream", "constructor") => {
            construct_transform(session, ctx, args);
            true
        }
        ("TransformStream", "readable") => {
            let Some(tr) = session.streams.transforms.get(&receiver) else {
                ctx.throw_type_error("Invalid TransformStream");
                return true;
            };
            ctx.ret_val(tr.readable_val);
            true
        }
        ("TransformStream", "writable") => {
            let Some(tr) = session.streams.transforms.get(&receiver) else {
                ctx.throw_type_error("Invalid TransformStream");
                return true;
            };
            ctx.ret_val(tr.writable_val);
            true
        }
        ("TransformStreamDefaultController", "desiredSize") => {
            let desired = session
                .streams
                .transform_controllers
                .get(&receiver)
                .and_then(|tid| session.streams.transforms.get(tid))
                .and_then(|tr| session.streams.readables.get(&tr.readable_id))
                .and_then(|r| r.desired_size());
            let v = session.allocate_id();
            ctx.drop_later(v);
            match desired {
                Some(n) => ctx.new_number(v, n),
                None => ctx.new_null(v),
            }
            ctx.ret_val(v);
            true
        }
        ("TransformStreamDefaultController", "enqueue") => {
            let Some(&tid) = session.streams.transform_controllers.get(&receiver) else {
                ctx.throw_type_error("Invalid controller");
                return true;
            };
            let chunk = args.first().copied().unwrap_or_else(|| {
                let u = session.allocate_id();
                ctx.new_undefined(u);
                u
            });
            enqueue_readable(session, ctx, tid, chunk);
            ctx.done();
            true
        }
        ("TransformStreamDefaultController", "error") => {
            if let Some(&tid) = session.streams.transform_controllers.get(&receiver) {
                let err = args.first().copied().unwrap_or_else(|| {
                    let u = session.allocate_id();
                    ctx.new_undefined(u);
                    u
                });
                error_both(session, ctx, tid, err);
            }
            ctx.done();
            true
        }
        ("TransformStreamDefaultController", "terminate") => {
            if let Some(&tid) = session.streams.transform_controllers.get(&receiver) {
                terminate_transform(session, ctx, tid);
            }
            ctx.done();
            true
        }
        _ => false,
    }
}

fn construct_transform(session: &mut Session, ctx: &mut ScriptCtx, args: &[u64]) {
    let transformer = args.first().copied();
    let w_strat = args.get(1).copied();
    let r_strat = args.get(2).copied();
    let realm = ctx.realm;
    if let Some(t_val) = transformer {
        ctx.inspect(
            t_val,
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
                    c.throw_type_error("Transformer must be an object");
                    return;
                }
                let tv = if matches!(fb.js_type, JsType::Undefined | JsType::Null) {
                    0
                } else {
                    t_val
                };
                read_transformer(s, c, realm, tv, w_strat, r_strat);
            }),
        );
    } else {
        read_transformer(session, ctx, realm, 0, w_strat, r_strat);
    }
}

fn read_transformer(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    realm: u32,
    tv: u64,
    w_strat: Option<u64>,
    r_strat: Option<u64>,
) {
    if tv == 0 {
        read_pair_strategies(session, ctx, realm, 0, 0, 0, 0, 0, w_strat, r_strat);
        return;
    }
    let start_v = session.allocate_id();
    let trans_v = session.allocate_id();
    let flush_v = session.allocate_id();
    let cancel_v = session.allocate_id();
    ctx.get_prop(
        tv,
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
                tv,
                trans_v,
                "transform",
                Box::new(move |_s2, c2, fb2| {
                    if !fb2.ok() {
                        c2.throw_val(trans_v);
                        return;
                    }
                    if fb2.js_type != JsType::Undefined && !is_js_callable(fb2.js_type) {
                        c2.throw_type_error("transform must be a function");
                        return;
                    }
                    let trans_fn = if fb2.js_type == JsType::Function {
                        trans_v
                    } else {
                        0
                    };
                    c2.get_prop(
                        tv,
                        flush_v,
                        "flush",
                        Box::new(move |_s3, c3, fb3| {
                            if !fb3.ok() {
                                c3.throw_val(flush_v);
                                return;
                            }
                            if fb3.js_type != JsType::Undefined && !is_js_callable(fb3.js_type) {
                                c3.throw_type_error("flush must be a function");
                                return;
                            }
                            let flush_fn = if fb3.js_type == JsType::Function {
                                flush_v
                            } else {
                                0
                            };
                            c3.get_prop(
                                tv,
                                cancel_v,
                                "cancel",
                                Box::new(move |s4, c4, fb4| {
                                    if !fb4.ok() {
                                        c4.throw_val(cancel_v);
                                        return;
                                    }
                                    if fb4.js_type != JsType::Undefined
                                        && !is_js_callable(fb4.js_type)
                                    {
                                        c4.throw_type_error("cancel must be a function");
                                        return;
                                    }
                                    let cancel_fn = if fb4.js_type == JsType::Function {
                                        cancel_v
                                    } else {
                                        0
                                    };
                                    read_pair_strategies(
                                        s4, c4, realm, tv, start_fn, trans_fn, flush_fn, cancel_fn,
                                        w_strat, r_strat,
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
fn read_pair_strategies(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    realm: u32,
    tv: u64,
    start_fn: u64,
    trans_fn: u64,
    flush_fn: u64,
    cancel_fn: u64,
    w_strat: Option<u64>,
    r_strat: Option<u64>,
) {
    read_one_strat(
        session,
        ctx,
        w_strat,
        1.0,
        Box::new(move |s, c, w_sz, w_hwm| {
            read_one_strat(
                s,
                c,
                r_strat,
                0.0,
                Box::new(move |s2, c2, r_sz, r_hwm| {
                    finish_transform(
                        s2, c2, realm, tv, start_fn, trans_fn, flush_fn, cancel_fn, w_sz, w_hwm,
                        r_sz, r_hwm,
                    );
                }),
            );
        }),
    );
}

type StratCont = Box<dyn FnOnce(&mut Session, &mut ScriptCtx, u64, f64)>;

fn read_one_strat(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    strat: Option<u64>,
    default_hwm: f64,
    done: StratCont,
) {
    let Some(sv) = strat else {
        done(session, ctx, 0, default_hwm);
        return;
    };
    ctx.inspect(
        sv,
        ABSENT,
        Box::new(move |s, c, fb| {
            if matches!(fb.js_type, JsType::Undefined | JsType::Null) {
                done(s, c, 0, default_hwm);
                return;
            }
            let size_v = s.allocate_id();
            let hwm_v = s.allocate_id();
            c.drop_later(hwm_v);
            c.get_prop(
                sv,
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
                        sv,
                        hwm_v,
                        "highWaterMark",
                        Box::new(move |s3, c3, fb3| {
                            if !fb3.ok() {
                                c3.throw_val(hwm_v);
                                return;
                            }
                            if fb3.js_type == JsType::Undefined {
                                done(s3, c3, size_fn, default_hwm);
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
                                        c4.throw_range_error("highWaterMark must be non-negative");
                                        return;
                                    }
                                    done(s4, c4, size_fn, fb4.number);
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
fn finish_transform(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    realm: u32,
    tv: u64,
    start_fn: u64,
    trans_fn: u64,
    flush_fn: u64,
    cancel_fn: u64,
    w_sz: u64,
    w_hwm: f64,
    r_sz: u64,
    r_hwm: f64,
) {
    let (tid, t_brand) =
        insert_stream_obj(session, realm, "TransformStream", StreamObjKind::Transform);
    let (ctrl_id, ctrl_brand) = insert_stream_obj(
        session,
        realm,
        "TransformStreamDefaultController",
        StreamObjKind::TransformController,
    );
    let ctrl_val = session.allocate_id();
    ctx.wrap_native(ctrl_val, ctrl_id, ctrl_brand);
    let pull_hook: PullHook = Rc::new(move |s, c, _| {
        set_backpressure(s, c, tid, false);
    });
    let cancel_hook: CancelHook = Rc::new(move |s, c, _, reason| {
        let (wid, cfn, tval) = match s.streams.transforms.get(&tid) {
            Some(tr) => (tr.writable_id, tr.cancel_fn, tr.transformer_val),
            None => return None,
        };
        if cfn == 0 {
            writable::start_erroring(s, c, wid, reason);
            writable::finish_erroring(s, c, wid);
            return None;
        }
        let call_res = s.allocate_id();
        let out_p = s.allocate_id();
        let out_r = s.allocate_id();
        c.drop_later(call_res);
        c.new_promise(out_p, out_r);
        c.call(
            cfn,
            tval,
            call_res,
            vec![reason],
            Box::new(move |s2, c2, fb| {
                if !fb.ok() {
                    error_both(s2, c2, tid, call_res);
                    c2.reject_promise(out_r, call_res);
                    c2.drop_later(out_r);
                    return;
                }
                let adopted = s2.allocate_id();
                c2.drop_later(adopted);
                c2.adopt_promise(adopted, call_res);
                let ok = add_reaction(s2, realm, move |s3, c3, _| {
                    let u = s3.allocate_id();
                    c3.drop_later(u);
                    c3.new_undefined(u);
                    c3.resolve_promise(out_r, u);
                    c3.drop_later(out_r);
                });
                let err = add_reaction(s2, realm, move |s3, c3, e| {
                    error_both(s3, c3, tid, e);
                    c3.reject_promise(out_r, e);
                    c3.drop_later(out_r);
                });
                c2.then_promise(adopted, ok, err, true);
            }),
        );
        Some(out_p)
    });
    let (rid, r_val) = readable::create_internal(
        session,
        ctx,
        realm,
        false,
        r_hwm,
        r_sz,
        Some(pull_hook),
        Some(cancel_hook),
    );
    let write_hook: WriteHook = Rc::new(move |s, c, _, chunk| {
        let (tfn, tval, cval) = match s.streams.transforms.get(&tid) {
            Some(tr) => (tr.transform_fn, tr.transformer_val, tr.ctrl_val),
            None => return None,
        };
        if tfn == 0 {
            enqueue_readable(s, c, tid, chunk);
            return None;
        }
        let call_res = s.allocate_id();
        let out_p = s.allocate_id();
        let out_r = s.allocate_id();
        c.drop_later(call_res);
        c.new_promise(out_p, out_r);
        c.call(
            tfn,
            tval,
            call_res,
            vec![chunk, cval],
            Box::new(move |s2, c2, fb| {
                if !fb.ok() {
                    error_both(s2, c2, tid, call_res);
                    c2.reject_promise(out_r, call_res);
                    c2.drop_later(out_r);
                    return;
                }
                let adopted = s2.allocate_id();
                c2.drop_later(adopted);
                c2.adopt_promise(adopted, call_res);
                let ok = add_reaction(s2, realm, move |s3, c3, _| {
                    let u = s3.allocate_id();
                    c3.drop_later(u);
                    c3.new_undefined(u);
                    c3.resolve_promise(out_r, u);
                    c3.drop_later(out_r);
                });
                let err = add_reaction(s2, realm, move |s3, c3, e| {
                    error_both(s3, c3, tid, e);
                    c3.reject_promise(out_r, e);
                    c3.drop_later(out_r);
                });
                c2.then_promise(adopted, ok, err, true);
            }),
        );
        Some(out_p)
    });
    let close_hook: CloseHook = Rc::new(move |s, c, _| {
        let (ffn, tval, cval, term) = match s.streams.transforms.get(&tid) {
            Some(tr) => (tr.flush_fn, tr.transformer_val, tr.ctrl_val, tr.terminated),
            None => return None,
        };
        if term {
            return None;
        }
        if ffn == 0 {
            readable::close_stream(s, c, rid);
            return None;
        }
        let call_res = s.allocate_id();
        let out_p = s.allocate_id();
        let out_r = s.allocate_id();
        c.drop_later(call_res);
        c.new_promise(out_p, out_r);
        c.call(
            ffn,
            tval,
            call_res,
            vec![cval],
            Box::new(move |s2, c2, fb| {
                if !fb.ok() {
                    error_both(s2, c2, tid, call_res);
                    c2.reject_promise(out_r, call_res);
                    c2.drop_later(out_r);
                    return;
                }
                let adopted = s2.allocate_id();
                c2.drop_later(adopted);
                c2.adopt_promise(adopted, call_res);
                let ok = add_reaction(s2, realm, move |s3, c3, _| {
                    let r_st = s3.streams.readables.get(&rid).map(|r| r.status);
                    if r_st == Some(ReadableStatus::Readable) {
                        readable::close_stream(s3, c3, rid);
                    }
                    let u = s3.allocate_id();
                    c3.drop_later(u);
                    c3.new_undefined(u);
                    c3.resolve_promise(out_r, u);
                    c3.drop_later(out_r);
                });
                let err = add_reaction(s2, realm, move |s3, c3, e| {
                    error_both(s3, c3, tid, e);
                    c3.reject_promise(out_r, e);
                    c3.drop_later(out_r);
                });
                c2.then_promise(adopted, ok, err, true);
            }),
        );
        Some(out_p)
    });
    let abort_hook: AbortHook = Rc::new(move |s, c, _, reason| {
        readable::error_stream(s, c, rid, reason);
        None
    });
    let (wid, w_val) = writable::create_internal(
        session,
        ctx,
        realm,
        w_hwm,
        w_sz,
        Some(write_hook),
        Some(close_hook),
        Some(abort_hook),
    );
    session.streams.transform_controllers.insert(ctrl_id, tid);
    session.streams.transforms.insert(
        tid,
        TransformState {
            realm,
            readable_id: rid,
            readable_val: r_val,
            writable_id: wid,
            writable_val: w_val,
            ctrl_id,
            ctrl_val,
            transformer_val: tv,
            transform_fn: trans_fn,
            flush_fn,
            cancel_fn,
            backpressure: false,
            backpressure_res: 0,
            backpressure_prom: 0,
            terminated: false,
        },
    );
    ctx.keep(tv);
    if start_fn == 0 {
        ctx.ret_bind(tid, t_brand);
        return;
    }
    let start_res = session.allocate_id();
    let prom_val = session.allocate_id();
    ctx.drop_later(start_res);
    ctx.drop_later(prom_val);
    ctx.call(
        start_fn,
        tv,
        start_res,
        vec![ctrl_val],
        Box::new(move |s, c, fb| {
            if !fb.ok() {
                c.throw_val(start_res);
                return;
            }
            c.adopt_promise(prom_val, start_res);
            let err = add_reaction(s, realm, move |s2, c2, e| {
                error_both(s2, c2, tid, e);
            });
            c.then_promise(prom_val, 0, err, true);
            c.ret_bind(tid, t_brand);
        }),
    );
}
