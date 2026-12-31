//! Built-in transform streams (`TextEncoderStream`, `TextDecoderStream`,
//! `CompressionStream`, `DecompressionStream`), `Blob.prototype.stream()`, and
//! stream-aware `Request`/`Response` body access & consumption.
use super::{
    StreamObjKind, add_reaction, insert_stream_obj, is_disturbed_readable, is_unusable_readable,
    new_type_error, readable, transform,
};
use crate::bridge::script_ops::ScriptCtx;
use crate::runtime::session::Session;
use pyv8c_web::{
    network::http::{Headers, Request, Response, form_data::FormData},
    primitives::{
        binary::Blob,
        encoding::TextDecoder,
        streams::{
            CompressionFormat, StreamingCompressor, StreamingDecompressor, StreamingTextEncoder,
        },
    },
};
use std::cell::RefCell;
use std::rc::Rc;

pub(crate) struct BuiltinState {
    pub(crate) readable_val: u64,
    pub(crate) writable_val: u64,
    pub(crate) encoding: String,
    pub(crate) fatal: bool,
    pub(crate) ignore_bom: bool,
}

fn create_blob_stream(session: &mut Session, ctx: &mut ScriptCtx, blob: Blob) -> (u64, u64) {
    let realm = ctx.realm;
    let data = blob.bytes().to_vec();
    let (sid, sval) = readable::create_internal(session, ctx, realm, true, 0.0, 0, None, None);
    if !data.is_empty() {
        readable::enqueue_bytes(session, ctx, sid, data);
    }
    readable::close_stream(session, ctx, sid);
    (sid, sval)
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
        ("TextEncoderStream", "constructor") => {
            let realm = ctx.realm;
            let enc = Rc::new(RefCell::new(StreamingTextEncoder::new()));
            let enc_t = enc.clone();
            let on_transform: transform::TransformHook = Rc::new(move |s, c, rid, chunk| {
                let err_slot = s.allocate_id();
                let p = s.allocate_id();
                let r = s.allocate_id();
                c.drop_later(err_slot);
                c.new_promise(p, r);
                let enc_c = enc_t.clone();
                c.to_string(
                    chunk,
                    err_slot,
                    Box::new(move |s2, c2, fb| {
                        if !fb.ok() {
                            c2.reject_promise(r, err_slot);
                            c2.drop_later(r);
                            return;
                        }
                        let bytes = enc_c.borrow_mut().encode_chunk(fb.utf16());
                        if !bytes.is_empty() {
                            let u8_v = s2.allocate_id();
                            c2.drop_later(u8_v);
                            c2.new_uint8_array(u8_v, bytes);
                            readable::enqueue_value(s2, c2, rid, u8_v, 1.0);
                        }
                        let u = s2.allocate_id();
                        c2.drop_later(u);
                        c2.new_undefined(u);
                        c2.resolve_promise(r, u);
                        c2.drop_later(r);
                    }),
                );
                Some(p)
            });
            let on_flush: transform::FlushHook = Rc::new(move |s, c, rid| {
                let bytes = enc.borrow_mut().flush();
                if !bytes.is_empty() {
                    let u8_v = s.allocate_id();
                    c.drop_later(u8_v);
                    c.new_uint8_array(u8_v, bytes);
                    readable::enqueue_value(s, c, rid, u8_v, 1.0);
                }
                None
            });
            let (_tid, r_val, w_val) =
                transform::create_builtin_pair(session, ctx, realm, on_transform, on_flush);
            session.script.add_ref(r_val);
            session.script.add_ref(w_val);
            let (id, brand) = insert_stream_obj(
                session,
                realm,
                "TextEncoderStream",
                StreamObjKind::TextEncoderStream,
            );
            session.streams.builtins.insert(
                id,
                BuiltinState {
                    readable_val: r_val,
                    writable_val: w_val,
                    encoding: "utf-8".into(),
                    fatal: false,
                    ignore_bom: false,
                },
            );
            ctx.ret_bind(id, brand);
            true
        }
        ("TextDecoderStream", "constructor") => {
            let realm = ctx.realm;
            let label_arg = args.first().copied();
            let opts_arg = args.get(1).copied();
            let read_opts = move |s: &mut Session, c: &mut ScriptCtx, label: Vec<u16>| {
                let done = move |s2: &mut Session,
                                 c2: &mut ScriptCtx,
                                 fatal: bool,
                                 ignore_bom: bool| {
                    let Some(dec) = TextDecoder::new(&label, fatal, ignore_bom) else {
                        c2.throw_range_error("The encoding label provided is invalid.");
                        return;
                    };
                    let encoding = dec.name();
                    let dec = Rc::new(RefCell::new(dec));
                    let dec_t = dec.clone();
                    let on_transform: transform::TransformHook =
                        Rc::new(move |s3, c3, rid, chunk| {
                            let p = s3.allocate_id();
                            let r = s3.allocate_id();
                            c3.new_promise(p, r);
                            let dec_c = dec_t.clone();
                            c3.read_bytes(
                                chunk,
                                Box::new(move |s4, c4, fb| {
                                    if !fb.ok() || fb.detached() {
                                        let e =
                                            new_type_error(s4, c4, "Expected a BufferSource chunk");
                                        c4.drop_later(e);
                                        c4.reject_promise(r, e);
                                        c4.drop_later(r);
                                        return;
                                    }
                                    match dec_c.borrow_mut().decode(fb.bytes(), true) {
                                        Some(units) => {
                                            if !units.is_empty() {
                                                let sv = s4.allocate_id();
                                                c4.drop_later(sv);
                                                c4.new_utf16(sv, units);
                                                readable::enqueue_value(s4, c4, rid, sv, 1.0);
                                            }
                                            let u = s4.allocate_id();
                                            c4.drop_later(u);
                                            c4.new_undefined(u);
                                            c4.resolve_promise(r, u);
                                            c4.drop_later(r);
                                        }
                                        None => {
                                            let e = new_type_error(
                                                s4,
                                                c4,
                                                "The encoded data was not valid.",
                                            );
                                            c4.drop_later(e);
                                            c4.reject_promise(r, e);
                                            c4.drop_later(r);
                                        }
                                    }
                                }),
                            );
                            Some(p)
                        });
                    let on_flush: transform::FlushHook =
                        Rc::new(
                            move |s3, c3, rid| match dec.borrow_mut().decode(&[], false) {
                                Some(units) => {
                                    if !units.is_empty() {
                                        let sv = s3.allocate_id();
                                        c3.drop_later(sv);
                                        c3.new_utf16(sv, units);
                                        readable::enqueue_value(s3, c3, rid, sv, 1.0);
                                    }
                                    None
                                }
                                None => {
                                    let p = s3.allocate_id();
                                    let r = s3.allocate_id();
                                    let e =
                                        new_type_error(s3, c3, "The encoded data was not valid.");
                                    c3.drop_later(e);
                                    c3.drop_later(r);
                                    c3.new_promise(p, r);
                                    c3.reject_promise(r, e);
                                    Some(p)
                                }
                            },
                        );
                    let (_tid, r_val, w_val) =
                        transform::create_builtin_pair(s2, c2, realm, on_transform, on_flush);
                    s2.script.add_ref(r_val);
                    s2.script.add_ref(w_val);
                    let (id, brand) = insert_stream_obj(
                        s2,
                        realm,
                        "TextDecoderStream",
                        StreamObjKind::TextDecoderStream,
                    );
                    s2.streams.builtins.insert(
                        id,
                        BuiltinState {
                            readable_val: r_val,
                            writable_val: w_val,
                            encoding,
                            fatal,
                            ignore_bom,
                        },
                    );
                    c2.ret_bind(id, brand);
                };
                let Some(ov) = opts_arg else {
                    done(s, c, false, false);
                    return;
                };
                let fv = s.allocate_id();
                let bv = s.allocate_id();
                c.drop_later(fv);
                c.drop_later(bv);
                c.get_prop(
                    ov,
                    fv,
                    "fatal",
                    Box::new(move |_s2, c2, fb| {
                        if !fb.ok() {
                            c2.throw_val(fv);
                            return;
                        }
                        c2.to_boolean(
                            fv,
                            Box::new(move |_s3, c3, fbf| {
                                let fatal = fbf.flag_bool();
                                c3.get_prop(
                                    ov,
                                    bv,
                                    "ignoreBOM",
                                    Box::new(move |_s4, c4, fbb| {
                                        if !fbb.ok() {
                                            c4.throw_val(bv);
                                            return;
                                        }
                                        c4.to_boolean(
                                            bv,
                                            Box::new(move |s5, c5, fbib| {
                                                done(s5, c5, fatal, fbib.flag_bool());
                                            }),
                                        );
                                    }),
                                );
                            }),
                        );
                    }),
                );
            };
            if let Some(lv) = label_arg {
                let err_slot = session.allocate_id();
                ctx.drop_later(err_slot);
                ctx.to_string(
                    lv,
                    err_slot,
                    Box::new(move |s, c, fb| {
                        if !fb.ok() {
                            c.throw_val(err_slot);
                            return;
                        }
                        let label = if fb.utf16().is_empty() {
                            "utf-8".encode_utf16().collect()
                        } else {
                            fb.utf16().to_vec()
                        };
                        read_opts(s, c, label);
                    }),
                );
            } else {
                read_opts(session, ctx, "utf-8".encode_utf16().collect());
            }
            true
        }
        ("CompressionStream" | "DecompressionStream", "constructor") => {
            let is_comp = owner == "CompressionStream";
            let Some(&fmt_val) = args.first() else {
                ctx.throw_type_error("1 argument required");
                return true;
            };
            let realm = ctx.realm;
            let err_slot = session.allocate_id();
            ctx.drop_later(err_slot);
            ctx.to_string(
                fmt_val,
                err_slot,
                Box::new(move |s, c, fb| {
                    if !fb.ok() {
                        c.throw_val(err_slot);
                        return;
                    }
                    let label = String::from_utf16_lossy(fb.utf16());
                    let Some(format) = CompressionFormat::parse(&label) else {
                        c.throw_type_error(format!("Unsupported compression format: '{label}'"));
                        return;
                    };
                    let (on_transform, on_flush): (transform::TransformHook, transform::FlushHook) =
                        if is_comp {
                            let st = Rc::new(RefCell::new(StreamingCompressor::new(format)));
                            let st_t = st.clone();
                            let t: transform::TransformHook = Rc::new(move |s2, c2, rid, chunk| {
                                let p = s2.allocate_id();
                                let r = s2.allocate_id();
                                c2.new_promise(p, r);
                                let st_c = st_t.clone();
                                c2.read_bytes(
                                    chunk,
                                    Box::new(move |s3, c3, fb2| {
                                        if !fb2.ok() || fb2.detached() {
                                            let e = new_type_error(
                                                s3,
                                                c3,
                                                "Expected a BufferSource chunk",
                                            );
                                            c3.drop_later(e);
                                            c3.reject_promise(r, e);
                                            c3.drop_later(r);
                                            return;
                                        }
                                        match st_c.borrow_mut().push(fb2.bytes()) {
                                            Ok(out) => {
                                                if !out.is_empty() {
                                                    let u8v = s3.allocate_id();
                                                    c3.drop_later(u8v);
                                                    c3.new_uint8_array(u8v, out);
                                                    readable::enqueue_value(s3, c3, rid, u8v, 1.0);
                                                }
                                                let u = s3.allocate_id();
                                                c3.drop_later(u);
                                                c3.new_undefined(u);
                                                c3.resolve_promise(r, u);
                                                c3.drop_later(r);
                                            }
                                            Err(msg) => {
                                                let e = new_type_error(s3, c3, msg);
                                                c3.drop_later(e);
                                                c3.reject_promise(r, e);
                                                c3.drop_later(r);
                                            }
                                        }
                                    }),
                                );
                                Some(p)
                            });
                            let f: transform::FlushHook =
                                Rc::new(move |s2, c2, rid| match st.borrow_mut().finish() {
                                    Ok(out) => {
                                        if !out.is_empty() {
                                            let u8v = s2.allocate_id();
                                            c2.drop_later(u8v);
                                            c2.new_uint8_array(u8v, out);
                                            readable::enqueue_value(s2, c2, rid, u8v, 1.0);
                                        }
                                        None
                                    }
                                    Err(msg) => {
                                        let p = s2.allocate_id();
                                        let r = s2.allocate_id();
                                        let e = new_type_error(s2, c2, msg);
                                        c2.drop_later(e);
                                        c2.drop_later(r);
                                        c2.new_promise(p, r);
                                        c2.reject_promise(r, e);
                                        Some(p)
                                    }
                                });
                            (t, f)
                        } else {
                            let st = Rc::new(RefCell::new(StreamingDecompressor::new(format)));
                            let st_t = st.clone();
                            let t: transform::TransformHook = Rc::new(move |s2, c2, rid, chunk| {
                                let p = s2.allocate_id();
                                let r = s2.allocate_id();
                                c2.new_promise(p, r);
                                let st_c = st_t.clone();
                                c2.read_bytes(
                                    chunk,
                                    Box::new(move |s3, c3, fb2| {
                                        if !fb2.ok() || fb2.detached() {
                                            let e = new_type_error(
                                                s3,
                                                c3,
                                                "Expected a BufferSource chunk",
                                            );
                                            c3.drop_later(e);
                                            c3.reject_promise(r, e);
                                            c3.drop_later(r);
                                            return;
                                        }
                                        match st_c.borrow_mut().push(fb2.bytes()) {
                                            Ok(out) => {
                                                if !out.is_empty() {
                                                    let u8v = s3.allocate_id();
                                                    c3.drop_later(u8v);
                                                    c3.new_uint8_array(u8v, out);
                                                    readable::enqueue_value(s3, c3, rid, u8v, 1.0);
                                                }
                                                let u = s3.allocate_id();
                                                c3.drop_later(u);
                                                c3.new_undefined(u);
                                                c3.resolve_promise(r, u);
                                                c3.drop_later(r);
                                            }
                                            Err(msg) => {
                                                let e = new_type_error(s3, c3, msg);
                                                c3.drop_later(e);
                                                c3.reject_promise(r, e);
                                                c3.drop_later(r);
                                            }
                                        }
                                    }),
                                );
                                Some(p)
                            });
                            let f: transform::FlushHook =
                                Rc::new(move |s2, c2, rid| match st.borrow_mut().finish() {
                                    Ok(out) => {
                                        if !out.is_empty() {
                                            let u8v = s2.allocate_id();
                                            c2.drop_later(u8v);
                                            c2.new_uint8_array(u8v, out);
                                            readable::enqueue_value(s2, c2, rid, u8v, 1.0);
                                        }
                                        None
                                    }
                                    Err(msg) => {
                                        let p = s2.allocate_id();
                                        let r = s2.allocate_id();
                                        let e = new_type_error(s2, c2, msg);
                                        c2.drop_later(e);
                                        c2.drop_later(r);
                                        c2.new_promise(p, r);
                                        c2.reject_promise(r, e);
                                        Some(p)
                                    }
                                });
                            (t, f)
                        };
                    let (_tid, r_val, w_val) =
                        transform::create_builtin_pair(s, c, realm, on_transform, on_flush);
                    s.script.add_ref(r_val);
                    s.script.add_ref(w_val);
                    let (kind, owner_name) = if is_comp {
                        (StreamObjKind::CompressionStream, "CompressionStream")
                    } else {
                        (StreamObjKind::DecompressionStream, "DecompressionStream")
                    };
                    let (id, brand) = insert_stream_obj(s, realm, owner_name, kind);
                    s.streams.builtins.insert(
                        id,
                        BuiltinState {
                            readable_val: r_val,
                            writable_val: w_val,
                            encoding: String::new(),
                            fatal: false,
                            ignore_bom: false,
                        },
                    );
                    c.ret_bind(id, brand);
                }),
            );
            true
        }
        (
            "TextEncoderStream" | "TextDecoderStream" | "CompressionStream" | "DecompressionStream",
            "readable" | "writable" | "encoding" | "fatal" | "ignoreBOM",
        ) => {
            let Some(b) = session.streams.builtins.get(&receiver) else {
                ctx.throw_type_error("Invalid stream object");
                return true;
            };
            let (r_val, w_val, enc, fatal, ignore_bom) = (
                b.readable_val,
                b.writable_val,
                b.encoding.clone(),
                b.fatal,
                b.ignore_bom,
            );
            match member {
                "readable" => ctx.ret_val(r_val),
                "writable" => ctx.ret_val(w_val),
                "encoding" => {
                    let v = session.allocate_id();
                    ctx.drop_later(v);
                    ctx.new_utf8(v, enc);
                    ctx.ret_val(v);
                }
                "fatal" => {
                    let v = session.allocate_id();
                    ctx.drop_later(v);
                    ctx.new_bool(v, fatal);
                    ctx.ret_val(v);
                }
                "ignoreBOM" => {
                    let v = session.allocate_id();
                    ctx.drop_later(v);
                    ctx.new_bool(v, ignore_bom);
                    ctx.ret_val(v);
                }
                _ => return false,
            }
            true
        }
        ("Blob", "stream") => {
            let Some(blob) = session.objects.get(&receiver).and_then(Blob::get).cloned() else {
                ctx.throw_type_error("Invalid Blob");
                return true;
            };
            let (_sid, sval) = create_blob_stream(session, ctx, blob);
            ctx.drop_later(sval);
            ctx.ret_val(sval);
            true
        }
        ("Response" | "Request", "body") => {
            handle_fetch_body_get(session, ctx, owner == "Response", receiver);
            true
        }
        ("Response" | "Request", "bodyUsed") => {
            let used = get_fetch_body_used(session, owner == "Response", receiver);
            let v = session.allocate_id();
            ctx.drop_later(v);
            ctx.new_bool(v, used);
            ctx.ret_val(v);
            true
        }
        ("Response" | "Request", "clone") => {
            handle_fetch_clone(session, ctx, owner == "Response", receiver);
            true
        }
        (
            "Response" | "Request",
            "arrayBuffer" | "bytes" | "text" | "json" | "blob" | "formData",
        ) => {
            handle_fetch_consume(session, ctx, owner == "Response", receiver, member);
            true
        }
        _ => false,
    }
}

fn get_fetch_body_used(session: &Session, is_resp: bool, id: u64) -> bool {
    let Some(obj) = session.objects.get(&id) else {
        return false;
    };
    let (used, body_stream) = if is_resp {
        let Some(r) = obj.downcast_ref::<Response>() else {
            return false;
        };
        (r.used, r.body_stream)
    } else {
        let Some(r) = obj.downcast_ref::<Request>() else {
            return false;
        };
        (r.used, r.body_stream)
    };
    used || body_stream.is_some_and(|sid| is_disturbed_readable(session, sid))
}

fn handle_fetch_body_get(session: &mut Session, ctx: &mut ScriptCtx, is_resp: bool, id: u64) {
    let (existing_stream, blob_opt) = {
        let Some(obj) = session.objects.get(&id) else {
            let n = session.allocate_id();
            ctx.drop_later(n);
            ctx.new_null(n);
            ctx.ret_val(n);
            return;
        };
        if is_resp {
            let Some(r) = obj.downcast_ref::<Response>() else {
                return;
            };
            (r.body_stream, r.body.clone())
        } else {
            let Some(r) = obj.downcast_ref::<Request>() else {
                return;
            };
            (r.body_stream, r.body.clone())
        }
    };
    if let Some(sid) = existing_stream {
        let brand = *session.plan.classes.get("ReadableStream").unwrap_or(&0);
        let v = session.allocate_id();
        ctx.drop_later(v);
        ctx.wrap_native(v, sid, brand);
        ctx.ret_val(v);
        return;
    }
    let Some(blob) = blob_opt else {
        let n = session.allocate_id();
        ctx.drop_later(n);
        ctx.new_null(n);
        ctx.ret_val(n);
        return;
    };
    let (sid, sval) = create_blob_stream(session, ctx, blob);
    if let Some(obj) = session.objects.get_mut(&id) {
        if is_resp {
            if let Some(r) = Response::object_mut(obj) {
                r.body_stream = Some(sid);
            }
        } else if let Some(r) = Request::object_mut(obj) {
            r.body_stream = Some(sid);
        }
    }
    ctx.ret_val(sval);
}

fn handle_fetch_clone(session: &mut Session, ctx: &mut ScriptCtx, is_resp: bool, id: u64) {
    let (used, body_stream) = {
        let Some(obj) = session.objects.get(&id) else {
            ctx.throw_type_error("Invalid receiver");
            return;
        };
        if is_resp {
            let Some(r) = obj.downcast_ref::<Response>() else {
                ctx.throw_type_error("Invalid Response");
                return;
            };
            (r.used, r.body_stream)
        } else {
            let Some(r) = obj.downcast_ref::<Request>() else {
                ctx.throw_type_error("Invalid Request");
                return;
            };
            (r.used, r.body_stream)
        }
    };
    if used || body_stream.is_some_and(|sid| is_unusable_readable(session, sid)) {
        ctx.throw_type_error("Body is already used");
        return;
    }
    let (b1, b2) = if let Some(sid) = body_stream {
        match readable::perform_tee_pair(session, ctx, sid) {
            Ok((b1, _v1, b2, _v2)) => (Some(b1), Some(b2)),
            Err(msg) => {
                ctx.throw_type_error(msg);
                return;
            }
        }
    } else {
        (None, None)
    };
    let cloned_id = if is_resp {
        let Some(r) = session
            .objects
            .get(&id)
            .and_then(|o| o.downcast_ref::<Response>())
            .cloned()
        else {
            ctx.throw_type_error("Invalid Response");
            return;
        };
        let mut clone = r;
        if let Some(h) = clone.headers_id.take()
            && let Some(hdr) = session.objects.typed::<Headers>(h)
        {
            clone.headers = hdr.clone();
        }
        if let Some(stream1) = b1
            && let Some(orig) = session.objects.get_mut(&id).and_then(Response::object_mut)
        {
            orig.body_stream = Some(stream1);
        }
        clone.body_stream = b2;
        session.insert(clone.object())
    } else {
        let Some(r) = session
            .objects
            .get(&id)
            .and_then(|o| o.downcast_ref::<Request>())
            .cloned()
        else {
            ctx.throw_type_error("Invalid Request");
            return;
        };
        let mut clone = r;
        if let Some(h) = clone.headers_id.take()
            && let Some(hdr) = session.objects.typed::<Headers>(h)
        {
            clone.headers = hdr.clone();
        }
        if let Some(stream1) = b1
            && let Some(orig) = session.objects.get_mut(&id).and_then(Request::object_mut)
        {
            orig.body_stream = Some(stream1);
        }
        clone.body_stream = b2;
        session.insert(clone.object())
    };
    let brand = *session
        .plan
        .classes
        .get(if is_resp { "Response" } else { "Request" })
        .unwrap_or(&0);
    let v = session.allocate_id();
    ctx.drop_later(v);
    ctx.wrap_native(v, cloned_id, brand);
    ctx.ret_val(v);
}

fn finish_body_bytes(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    member: &str,
    bytes: Vec<u8>,
    mime: &str,
    resolver: u64,
) {
    match member {
        "text" => {
            let slice = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
            let text = String::from_utf8_lossy(slice).into_owned();
            let v = session.allocate_id();
            ctx.drop_later(v);
            ctx.new_utf8(v, text);
            ctx.resolve_promise(resolver, v);
        }
        "json" => {
            let slice = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
            let text = String::from_utf8_lossy(slice).into_owned();
            let v = session.allocate_id();
            ctx.drop_later(v);
            ctx.parse_json(
                v,
                text,
                Box::new(move |_, c, fb| {
                    if fb.ok() {
                        c.resolve_promise(resolver, v);
                    } else {
                        c.reject_promise(resolver, v);
                    }
                    c.drop_later(resolver);
                }),
            );
        }
        "arrayBuffer" | "bytes" => {
            let v = session.allocate_id();
            ctx.drop_later(v);
            ctx.new_uint8_array(v, bytes);
            if member == "arrayBuffer" {
                let buf = session.allocate_id();
                ctx.drop_later(buf);
                ctx.get_prop(
                    v,
                    buf,
                    "buffer",
                    Box::new(move |_, c, fb| {
                        if fb.ok() {
                            c.resolve_promise(resolver, buf);
                        } else {
                            c.reject_promise(resolver, buf);
                        }
                    }),
                );
            } else {
                ctx.resolve_promise(resolver, v);
            }
        }
        "blob" => {
            let blob = Blob::from_bytes(bytes, mime);
            let bid = session.insert(blob.into_object());
            let brand = *session.plan.classes.get("Blob").unwrap_or(&0);
            let v = session.allocate_id();
            ctx.drop_later(v);
            ctx.wrap_native(v, bid, brand);
            ctx.resolve_promise(resolver, v);
        }
        "formData" => {
            let ct = (!mime.is_empty()).then_some(mime);
            match FormData::parse_body(&bytes, ct) {
                Ok(fd) => {
                    let fid = session.insert(fd.object());
                    let brand = *session.plan.classes.get("FormData").unwrap_or(&0);
                    let v = session.allocate_id();
                    ctx.drop_later(v);
                    ctx.wrap_native(v, fid, brand);
                    ctx.resolve_promise(resolver, v);
                }
                Err(msg) => {
                    let e = new_type_error(session, ctx, msg);
                    ctx.drop_later(e);
                    ctx.reject_promise(resolver, e);
                }
            }
        }
        _ => {}
    }
}

fn handle_fetch_consume(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    is_resp: bool,
    id: u64,
    member: &str,
) {
    let (used, body_stream, blob_opt, headers_id, inline_ct) = {
        let Some(obj) = session.objects.get(&id) else {
            ctx.throw_type_error("Invalid receiver");
            return;
        };
        if is_resp {
            let Some(r) = obj.downcast_ref::<Response>() else {
                return;
            };
            (
                r.used,
                r.body_stream,
                r.body.clone(),
                r.headers_id,
                r.headers.get("content-type").map(str::to_owned),
            )
        } else {
            let Some(r) = obj.downcast_ref::<Request>() else {
                return;
            };
            (
                r.used,
                r.body_stream,
                r.body.clone(),
                r.headers_id,
                r.headers.get("content-type").map(str::to_owned),
            )
        }
    };
    if used || body_stream.is_some_and(|sid| is_unusable_readable(session, sid)) {
        ctx.throw_type_error("Body has already been consumed");
        return;
    }
    let mime = headers_id
        .and_then(|h| session.objects.typed::<Headers>(h))
        .and_then(|h| h.get("content-type").map(str::to_owned))
        .or(inline_ct)
        .unwrap_or_default();

    let prom = session.allocate_id();
    let resolver = session.allocate_id();
    ctx.drop_later(prom);
    ctx.new_promise(prom, resolver);

    if let Some(sid) = body_stream {
        if let Some(obj) = session.objects.get_mut(&id) {
            if is_resp {
                if let Some(r) = Response::object_mut(obj) {
                    r.used = true;
                }
            } else if let Some(r) = Request::object_mut(obj) {
                r.used = true;
            }
        }
        let Ok((reader_id, _)) = readable::acquire_default_reader(session, ctx, sid) else {
            let e = new_type_error(session, ctx, "Body stream is locked");
            ctx.drop_later(e);
            ctx.reject_promise(resolver, e);
            ctx.drop_later(resolver);
            ctx.ret_val(prom);
            return;
        };
        let realm = ctx.realm;
        let acc = Rc::new(RefCell::new(Vec::<u8>::new()));
        let member_owned = member.to_owned();
        drain_stream(
            session,
            ctx,
            realm,
            sid,
            reader_id,
            acc,
            member_owned,
            mime,
            resolver,
        );
        ctx.ret_val(prom);
        return;
    }

    if let Some(obj) = session.objects.get_mut(&id) {
        if is_resp {
            if let Some(r) = Response::object_mut(obj) {
                r.used = r.body.is_some();
                r.body = None;
            }
        } else if let Some(r) = Request::object_mut(obj) {
            r.used = r.body.is_some();
            r.body = None;
        }
    }
    let bytes = blob_opt.map(|b| b.bytes().to_vec()).unwrap_or_default();
    finish_body_bytes(session, ctx, member, bytes, &mime, resolver);
    ctx.drop_later(resolver);
    ctx.ret_val(prom);
}

#[allow(clippy::too_many_arguments)]
fn drain_stream(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    realm: u32,
    stream_id: u64,
    reader_id: u64,
    acc: Rc<RefCell<Vec<u8>>>,
    member: String,
    mime: String,
    resolver: u64,
) {
    let rp = session.allocate_id();
    ctx.drop_later(rp);
    readable::read_default(session, ctx, stream_id, rp);
    let ok = add_reaction(session, realm, move |s, c, res_obj| {
        let done_v = s.allocate_id();
        let val_v = s.allocate_id();
        c.drop_later(done_v);
        c.get_prop(
            res_obj,
            done_v,
            "done",
            Box::new(move |s2, c2, fb| {
                if fb.ok() && fb.flag_bool() {
                    readable::release_reader_lock(s2, c2, stream_id, reader_id);
                    let bytes = std::mem::take(&mut *acc.borrow_mut());
                    finish_body_bytes(s2, c2, &member, bytes, &mime, resolver);
                    c2.drop_later(resolver);
                    return;
                }
                c2.get_prop(
                    res_obj,
                    val_v,
                    "value",
                    Box::new(move |_s3, c3, _| {
                        c3.read_bytes(
                            val_v,
                            Box::new(move |s4, c4, fbb| {
                                if !fbb.ok() || fbb.detached() {
                                    readable::release_reader_lock(s4, c4, stream_id, reader_id);
                                    let e =
                                        new_type_error(s4, c4, "Stream chunk must be a Uint8Array");
                                    c4.drop_later(e);
                                    c4.reject_promise(resolver, e);
                                    c4.drop_later(resolver);
                                    return;
                                }
                                // Ensure it's a Uint8Array specifically (view_kind == 2).
                                if fbb.view_kind != 2 || fbb.byte_len != fbb.len {
                                    readable::release_reader_lock(s4, c4, stream_id, reader_id);
                                    let e =
                                        new_type_error(s4, c4, "Stream chunk must be a Uint8Array");
                                    c4.drop_later(e);
                                    c4.reject_promise(resolver, e);
                                    c4.drop_later(resolver);
                                    return;
                                }
                                acc.borrow_mut().extend_from_slice(fbb.bytes());
                                c4.drop_later(val_v);
                                drain_stream(
                                    s4, c4, realm, stream_id, reader_id, acc, member, mime,
                                    resolver,
                                );
                            }),
                        );
                    }),
                );
            }),
        );
    });
    let err = add_reaction(session, realm, move |s, c, e| {
        readable::release_reader_lock(s, c, stream_id, reader_id);
        c.reject_promise(resolver, e);
        c.drop_later(resolver);
    });
    ctx.then_promise(rp, ok, err, true);
}
