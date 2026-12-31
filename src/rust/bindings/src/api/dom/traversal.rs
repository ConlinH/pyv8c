//! Owner-local `TreeWalker`, `NodeIterator`, and `MediaQueryList.{addListener,
//! removeListener}` bindings routed through `Route::Script` (100% pure Rust).
use crate::bridge::script_ops::{JsType, ScriptCtx, ScriptEngine};
use crate::runtime::objects::Cleanup;
use crate::runtime::session::Session;
use pyv8c_web::Action;
use pyv8c_web::dom::tree::NodeId;
use pyv8c_web::object::Object;
use std::collections::HashMap;

const FILTER_ACCEPT: u16 = 1;
const FILTER_REJECT: u16 = 2;
const FILTER_SKIP: u16 = 3;

#[derive(Clone, Copy)]
pub(crate) struct TraversalTag;

pub(crate) struct WalkerState {
    pub(crate) realm: u32,
    pub(crate) root: NodeId,
    pub(crate) current: NodeId,
    pub(crate) what_to_show: u32,
    pub(crate) filter_val: u64,
    pub(crate) filter_is_fn: bool,
    pub(crate) active: bool,
}

pub(crate) struct IteratorState {
    pub(crate) realm: u32,
    pub(crate) root: NodeId,
    pub(crate) what_to_show: u32,
    pub(crate) filter_val: u64,
    pub(crate) filter_is_fn: bool,
    pub(crate) active: bool,
}

#[derive(Default)]
pub(crate) struct State {
    walkers: HashMap<u64, WalkerState>,
    iterators: HashMap<u64, IteratorState>,
}

impl State {
    pub(crate) fn release(
        &mut self,
        id: u64,
        tree: &mut pyv8c_web::dom::tree::Tree,
        script: &mut ScriptEngine,
    ) {
        if let Some(w) = self.walkers.remove(&id) {
            script.queue_drop(w.realm, w.filter_val);
        }
        if let Some(it) = self.iterators.remove(&id) {
            tree.iterator_remove(id);
            script.queue_drop(it.realm, it.filter_val);
        }
    }

    pub(crate) fn retire(
        &mut self,
        realm: u32,
        tree: &mut pyv8c_web::dom::tree::Tree,
        script: &mut ScriptEngine,
    ) {
        self.walkers.retain(|_, w| {
            if w.realm == realm {
                script.queue_drop(realm, w.filter_val);
                false
            } else {
                true
            }
        });
        self.iterators.retain(|&id, it| {
            if it.realm == realm {
                tree.iterator_remove(id);
                script.queue_drop(realm, it.filter_val);
                false
            } else {
                true
            }
        });
    }
}

pub(crate) fn signature(owner: &str, key: &str, action: Action) -> Option<u32> {
    use Action::*;
    Some(match (owner, key, action) {
        ("Document", "createTreeWalker" | "createNodeIterator", Method) => 1,
        ("TreeWalker", "root" | "whatToShow" | "filter" | "currentNode", Get) => 0,
        ("TreeWalker", "currentNode", Set) => 1,
        (
            "TreeWalker",
            "parentNode" | "firstChild" | "lastChild" | "previousSibling" | "nextSibling"
            | "previousNode" | "nextNode",
            Method,
        ) => 0,
        (
            "NodeIterator",
            "root" | "referenceNode" | "pointerBeforeReferenceNode" | "whatToShow" | "filter",
            Get,
        ) => 0,
        ("NodeIterator", "nextNode" | "previousNode" | "detach", Method) => 0,
        ("MediaQueryList", "addListener" | "removeListener", Method) => 1,
        _ => return None,
    })
}

fn to_u32(n: f64) -> u32 {
    if !n.is_finite() || n == 0.0 {
        0
    } else {
        n.trunc().rem_euclid(4_294_967_296.0) as u32
    }
}

fn to_u16(n: f64) -> u16 {
    if !n.is_finite() || n == 0.0 {
        0
    } else {
        n.trunc().rem_euclid(65_536.0) as u16
    }
}

fn ret_node(session: &mut Session, ctx: &mut ScriptCtx, node: Option<NodeId>) {
    let Some(node_id) = node else {
        let null_id = session.allocate_id();
        ctx.new_null(null_id);
        ctx.drop_later(null_id);
        ctx.ret_val(null_id);
        return;
    };
    session.dom.clear_links();
    let Some((handle, brand)) = session.expose_node_pair(node_id) else {
        let null_id = session.allocate_id();
        ctx.new_null(null_id);
        ctx.drop_later(null_id);
        ctx.ret_val(null_id);
        return;
    };
    session.dom.clear_links();
    ctx.ret_bind(handle, brand);
}

fn throw_dom_ex(session: &mut Session, ctx: &mut ScriptCtx, name: &str, message: &str) {
    let ex = pyv8c_web::primitives::exception::DomException::new(message.into(), name.into());
    let brand = *session.plan.classes.get("DOMException").unwrap_or(&0);
    let handle = session.insert(ex.into_object());
    ctx.throw_dom_exception(brand, handle);
}

fn filter_matches_what(session: &Session, node: NodeId, what_to_show: u32) -> bool {
    let kind = session.dom.tree.node_type(node);
    let bit = 1u32
        .checked_shl(u32::from(kind.saturating_sub(1)))
        .unwrap_or(0);
    what_to_show & bit != 0
}

fn set_active(session: &mut Session, id: u64, is_walker: bool, active: bool) {
    if is_walker {
        if let Some(w) = session.traversal.walkers.get_mut(&id) {
            w.active = active;
        }
    } else if let Some(it) = session.traversal.iterators.get_mut(&id) {
        it.active = active;
    }
}

fn get_filter_meta(session: &Session, id: u64, is_walker: bool) -> Option<(u32, u64, bool, bool)> {
    if is_walker {
        let w = session.traversal.walkers.get(&id)?;
        Some((w.what_to_show, w.filter_val, w.filter_is_fn, w.active))
    } else {
        let it = session.traversal.iterators.get(&id)?;
        Some((it.what_to_show, it.filter_val, it.filter_is_fn, it.active))
    }
}

type FilterCont = Box<dyn FnOnce(&mut Session, &mut ScriptCtx, u16)>;

fn run_filter(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    id: u64,
    is_walker: bool,
    node: NodeId,
    cont: FilterCont,
) {
    let Some((what, filter_val, filter_is_fn, active)) = get_filter_meta(session, id, is_walker)
    else {
        cont(session, ctx, FILTER_SKIP);
        return;
    };
    if active {
        throw_dom_ex(
            session,
            ctx,
            "InvalidStateError",
            "The iterator is already active.",
        );
        return;
    }
    if !filter_matches_what(session, node, what) {
        cont(session, ctx, FILTER_SKIP);
        return;
    }
    if filter_val == 0 {
        cont(session, ctx, FILTER_ACCEPT);
        return;
    }
    set_active(session, id, is_walker, true);
    session.dom.clear_links();
    let Some((node_handle, node_brand)) = session.expose_node_pair(node) else {
        set_active(session, id, is_walker, false);
        cont(session, ctx, FILTER_SKIP);
        return;
    };
    session.dom.clear_links();
    let node_val = session.allocate_id();
    ctx.wrap_native(node_val, node_handle, node_brand);
    ctx.drop_later(node_val);
    let res_val = session.allocate_id();
    let invoke_cb =
        move |_session: &mut Session, ctx: &mut ScriptCtx, fn_val: u64, this_val: u64| {
            ctx.call(
                fn_val,
                this_val,
                res_val,
                vec![node_val],
                Box::new(move |session, ctx, fb| {
                    ctx.drop_later(res_val);
                    if !fb.ok() {
                        set_active(session, id, is_walker, false);
                        ctx.throw_val(res_val);
                        return;
                    }
                    let err_val = session.allocate_id();
                    ctx.to_number(
                        res_val,
                        err_val,
                        Box::new(move |session, ctx, fb2| {
                            set_active(session, id, is_walker, false);
                            if !fb2.ok() {
                                ctx.drop_later(err_val);
                                ctx.throw_val(err_val);
                                return;
                            }
                            cont(session, ctx, to_u16(fb2.number));
                        }),
                    );
                }),
            );
        };
    if filter_is_fn {
        let undef_val = session.allocate_id();
        ctx.new_undefined(undef_val);
        ctx.drop_later(undef_val);
        invoke_cb(session, ctx, filter_val, undef_val);
    } else {
        let accept_fn = session.allocate_id();
        ctx.get_prop(
            filter_val,
            accept_fn,
            "acceptNode",
            Box::new(move |session, ctx, fb| {
                if !fb.ok() {
                    set_active(session, id, is_walker, false);
                    ctx.drop_later(accept_fn);
                    ctx.throw_val(accept_fn);
                    return;
                }
                ctx.drop_later(accept_fn);
                ctx.inspect(
                    accept_fn,
                    u32::MAX,
                    Box::new(move |session, ctx, fb2| {
                        if fb2.js_type != JsType::Function {
                            set_active(session, id, is_walker, false);
                            ctx.throw_type_error("Filter object must have an acceptNode function.");
                            return;
                        }
                        invoke_cb(session, ctx, accept_fn, filter_val);
                    }),
                );
            }),
        );
    }
}

fn step_walker_parent(session: &mut Session, ctx: &mut ScriptCtx, wid: u64, node: NodeId) {
    let Some(root) = session.traversal.walkers.get(&wid).map(|w| w.root) else {
        ret_node(session, ctx, None);
        return;
    };
    if node != root
        && let Some(parent) = session.dom.tree.parent(node)
    {
        run_filter(
            session,
            ctx,
            wid,
            true,
            parent,
            Box::new(move |session, ctx, result| {
                if result == FILTER_ACCEPT {
                    if let Some(w) = session.traversal.walkers.get_mut(&wid) {
                        w.current = parent;
                    }
                    ret_node(session, ctx, Some(parent));
                } else {
                    step_walker_parent(session, ctx, wid, parent);
                }
            }),
        );
        return;
    }
    ret_node(session, ctx, None);
}

fn step_walker_children(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    wid: u64,
    first: bool,
    cand: NodeId,
) {
    let Some(root) = session.traversal.walkers.get(&wid).map(|w| w.root) else {
        ret_node(session, ctx, None);
        return;
    };
    run_filter(
        session,
        ctx,
        wid,
        true,
        cand,
        Box::new(move |session, ctx, result| {
            if result == FILTER_ACCEPT {
                if let Some(w) = session.traversal.walkers.get_mut(&wid) {
                    w.current = cand;
                }
                ret_node(session, ctx, Some(cand));
                return;
            }
            if result == FILTER_SKIP {
                let child = if first {
                    session.dom.tree.first_child_of(cand)
                } else {
                    session.dom.tree.last_child_of(cand)
                };
                if let Some(c) = child {
                    step_walker_children(session, ctx, wid, first, c);
                    return;
                }
            }
            let mut cur = cand;
            loop {
                let sib = if first {
                    session.dom.tree.next_sibling_of(cur)
                } else {
                    session.dom.tree.previous_sibling_of(cur)
                };
                if let Some(s) = sib {
                    step_walker_children(session, ctx, wid, first, s);
                    return;
                }
                let Some(parent) = session.dom.tree.parent(cur) else {
                    ret_node(session, ctx, None);
                    return;
                };
                if parent == root
                    || session
                        .traversal
                        .walkers
                        .get(&wid)
                        .is_some_and(|w| parent == w.current)
                {
                    ret_node(session, ctx, None);
                    return;
                }
                cur = parent;
            }
        }),
    );
}

fn step_walker_siblings(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    wid: u64,
    next: bool,
    mut node: NodeId,
) {
    let Some(root) = session.traversal.walkers.get(&wid).map(|w| w.root) else {
        ret_node(session, ctx, None);
        return;
    };
    if node == root {
        ret_node(session, ctx, None);
        return;
    }
    let next_sib = |s: &Session, n: NodeId| {
        if next {
            s.dom.tree.next_sibling_of(n)
        } else {
            s.dom.tree.previous_sibling_of(n)
        }
    };
    let sib = next_sib(session, node);
    if let Some(cand) = sib {
        run_filter(
            session,
            ctx,
            wid,
            true,
            cand,
            Box::new(move |session, ctx, result| {
                if result == FILTER_ACCEPT {
                    if let Some(w) = session.traversal.walkers.get_mut(&wid) {
                        w.current = cand;
                    }
                    ret_node(session, ctx, Some(cand));
                    return;
                }
                let child = if next {
                    session.dom.tree.first_child_of(cand)
                } else {
                    session.dom.tree.last_child_of(cand)
                };
                if result == FILTER_SKIP
                    && let Some(c) = child
                {
                    step_walker_siblings(session, ctx, wid, next, c);
                } else {
                    step_walker_siblings(session, ctx, wid, next, cand);
                }
            }),
        );
        return;
    }
    let Some(parent) = session.dom.tree.parent(node) else {
        ret_node(session, ctx, None);
        return;
    };
    if parent == root {
        ret_node(session, ctx, None);
        return;
    }
    node = parent;
    run_filter(
        session,
        ctx,
        wid,
        true,
        node,
        Box::new(move |session, ctx, result| {
            if result == FILTER_ACCEPT {
                ret_node(session, ctx, None);
            } else {
                step_walker_siblings(session, ctx, wid, next, node);
            }
        }),
    );
}

fn step_walker_next_node(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    wid: u64,
    mut node: NodeId,
    mut result: u16,
) {
    let Some(root) = session.traversal.walkers.get(&wid).map(|w| w.root) else {
        ret_node(session, ctx, None);
        return;
    };
    let next = if result != FILTER_REJECT
        && let Some(c) = session.dom.tree.first_child_of(node)
    {
        Some(c)
    } else {
        let mut found = None;
        loop {
            if node == root {
                break;
            }
            if let Some(s) = session.dom.tree.next_sibling_of(node) {
                found = Some(s);
                break;
            }
            let Some(p) = session.dom.tree.parent(node) else {
                break;
            };
            node = p;
        }
        found
    };
    let Some(cand) = next else {
        ret_node(session, ctx, None);
        return;
    };
    result = FILTER_ACCEPT;
    let _ = result;
    run_filter(
        session,
        ctx,
        wid,
        true,
        cand,
        Box::new(move |session, ctx, res| {
            if res == FILTER_ACCEPT {
                if let Some(w) = session.traversal.walkers.get_mut(&wid) {
                    w.current = cand;
                }
                ret_node(session, ctx, Some(cand));
            } else {
                step_walker_next_node(session, ctx, wid, cand, res);
            }
        }),
    );
}

fn step_walker_prev_node(session: &mut Session, ctx: &mut ScriptCtx, wid: u64, node: NodeId) {
    let Some(root) = session.traversal.walkers.get(&wid).map(|w| w.root) else {
        ret_node(session, ctx, None);
        return;
    };
    if node == root {
        ret_node(session, ctx, None);
        return;
    }
    if let Some(mut sib) = session.dom.tree.previous_sibling_of(node) {
        let descend = move |session: &mut Session, ctx: &mut ScriptCtx, n: NodeId| {
            step_walker_prev_descend(session, ctx, wid, n);
        };
        let _ = &mut sib;
        descend(session, ctx, sib);
        return;
    }
    let Some(parent) = session.dom.tree.parent(node) else {
        ret_node(session, ctx, None);
        return;
    };
    if parent == root {
        ret_node(session, ctx, None);
        return;
    }
    run_filter(
        session,
        ctx,
        wid,
        true,
        parent,
        Box::new(move |session, ctx, res| {
            if res == FILTER_ACCEPT {
                if let Some(w) = session.traversal.walkers.get_mut(&wid) {
                    w.current = parent;
                }
                ret_node(session, ctx, Some(parent));
            } else {
                step_walker_prev_node(session, ctx, wid, parent);
            }
        }),
    );
}

fn step_walker_prev_descend(session: &mut Session, ctx: &mut ScriptCtx, wid: u64, cand: NodeId) {
    run_filter(
        session,
        ctx,
        wid,
        true,
        cand,
        Box::new(move |session, ctx, res| {
            if res == FILTER_REJECT {
                step_walker_prev_node(session, ctx, wid, cand);
                return;
            }
            if let Some(last) = session.dom.tree.last_child_of(cand) {
                step_walker_prev_descend(session, ctx, wid, last);
                return;
            }
            if res == FILTER_ACCEPT {
                if let Some(w) = session.traversal.walkers.get_mut(&wid) {
                    w.current = cand;
                }
                ret_node(session, ctx, Some(cand));
            } else {
                step_walker_prev_node(session, ctx, wid, cand);
            }
        }),
    );
}

fn step_iterator(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    iid: u64,
    next: bool,
    cand: NodeId,
    before: bool,
) {
    session.dom.tree.iterator_set(iid, cand, before);
    run_filter(
        session,
        ctx,
        iid,
        false,
        cand,
        Box::new(move |session, ctx, res| {
            if res == FILTER_ACCEPT {
                ret_node(session, ctx, Some(cand));
                return;
            }
            let Some(live) = session.dom.tree.iterator_get(iid) else {
                ret_node(session, ctx, None);
                return;
            };
            let following = if next {
                if !live.pointer_before {
                    session
                        .dom
                        .tree
                        .tree_next_in_order(live.root, live.reference)
                } else {
                    Some(live.reference)
                }
            } else if live.pointer_before {
                session
                    .dom
                    .tree
                    .tree_prev_in_order(live.root, live.reference)
            } else {
                Some(live.reference)
            };
            if let Some(n) = following {
                step_iterator(session, ctx, iid, next, n, !next);
            } else {
                ret_node(session, ctx, None);
            }
        }),
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn enter(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    owner: &str,
    member: &str,
    action: Action,
    receiver: u64,
    receiver_val: u64,
    args: &[u64],
) -> bool {
    match (owner, member, action) {
        ("Document", "createTreeWalker" | "createNodeIterator", Action::Method) => {
            if args.is_empty() {
                ctx.throw_type_error("Missing required argument 'root'.");
                return true;
            }
            let is_walker = member == "createTreeWalker";
            let root_arg = args[0];
            let what_arg = args.get(1).copied().unwrap_or(0);
            let filter_arg = args.get(2).copied().unwrap_or(0);
            let node_brand = *session.plan.classes.get("Node").unwrap_or(&0);
            ctx.inspect(
                root_arg,
                node_brand,
                Box::new(move |session, ctx, fb| {
                    if !fb.ok() || !session.is_node(fb.id) {
                        ctx.throw_type_error("Argument 1 must be a Node.");
                        return;
                    }
                    let Some(root_node) = session.dom.node_id(fb.id) else {
                        ctx.throw_type_error("Argument 1 must be a Node.");
                        return;
                    };
                    let after_what =
                        move |session: &mut Session, ctx: &mut ScriptCtx, what: u32| {
                            let finish =
                                move |session: &mut Session,
                                      ctx: &mut ScriptCtx,
                                      filter_val: u64,
                                      filter_is_fn: bool| {
                                    if filter_val != 0 {
                                        ctx.keep(filter_val);
                                        session.script.add_ref(filter_val);
                                    }
                                    let realm = ctx.realm;
                                    let iface = if is_walker {
                                        "TreeWalker"
                                    } else {
                                        "NodeIterator"
                                    };
                                    let brand = *session.plan.classes.get(iface).unwrap_or(&0);
                                    let id = session.insert_owned(
                                        Cleanup::Traversal,
                                        Object::host_object_with_base(iface, iface, TraversalTag),
                                    );
                                    if is_walker {
                                        session.traversal.walkers.insert(
                                            id,
                                            WalkerState {
                                                realm,
                                                root: root_node,
                                                current: root_node,
                                                what_to_show: what,
                                                filter_val,
                                                filter_is_fn,
                                                active: false,
                                            },
                                        );
                                    } else {
                                        session.dom.tree.iterator_create(id, root_node);
                                        session.traversal.iterators.insert(
                                            id,
                                            IteratorState {
                                                realm,
                                                root: root_node,
                                                what_to_show: what,
                                                filter_val,
                                                filter_is_fn,
                                                active: false,
                                            },
                                        );
                                    }
                                    ctx.ret_bind(id, brand);
                                };
                            if filter_arg == 0 {
                                finish(session, ctx, 0, false);
                                return;
                            }
                            ctx.inspect(
                                filter_arg,
                                u32::MAX,
                                Box::new(move |session, ctx, fbf| match fbf.js_type {
                                    JsType::Undefined | JsType::Null => {
                                        finish(session, ctx, 0, false);
                                    }
                                    JsType::Function => {
                                        finish(session, ctx, filter_arg, true);
                                    }
                                    JsType::Object
                                    | JsType::Native
                                    | JsType::Promise
                                    | JsType::ArrayBuffer
                                    | JsType::View
                                    | JsType::Error => {
                                        finish(session, ctx, filter_arg, false);
                                    }
                                    _ => {
                                        ctx.throw_type_error("Invalid NodeFilter argument.");
                                    }
                                }),
                            );
                        };
                    if what_arg == 0 {
                        after_what(session, ctx, 0xffff_ffff);
                        return;
                    }
                    ctx.inspect(
                        what_arg,
                        u32::MAX,
                        Box::new(move |session, ctx, wfb| {
                            if wfb.js_type == JsType::Undefined {
                                after_what(session, ctx, 0xffff_ffff);
                                return;
                            }
                            let err_val = session.allocate_id();
                            ctx.to_number(
                                what_arg,
                                err_val,
                                Box::new(move |session, ctx, nfb| {
                                    if !nfb.ok() {
                                        ctx.drop_later(err_val);
                                        ctx.throw_val(err_val);
                                        return;
                                    }
                                    after_what(session, ctx, to_u32(nfb.number));
                                }),
                            );
                        }),
                    );
                }),
            );
            true
        }
        ("TreeWalker", "root", Action::Get) => {
            let Some(w) = session.traversal.walkers.get(&receiver) else {
                ctx.throw_type_error("Illegal invocation");
                return true;
            };
            ret_node(session, ctx, Some(w.root));
            true
        }
        ("TreeWalker", "whatToShow", Action::Get) => {
            let Some(what) = session
                .traversal
                .walkers
                .get(&receiver)
                .map(|w| w.what_to_show)
            else {
                ctx.throw_type_error("Illegal invocation");
                return true;
            };
            let id = session.allocate_id();
            ctx.new_number(id, f64::from(what));
            ctx.drop_later(id);
            ctx.ret_val(id);
            true
        }
        ("TreeWalker", "filter", Action::Get) => {
            let Some(w) = session.traversal.walkers.get(&receiver) else {
                ctx.throw_type_error("Illegal invocation");
                return true;
            };
            if w.filter_val == 0 {
                let id = session.allocate_id();
                ctx.new_null(id);
                ctx.drop_later(id);
                ctx.ret_val(id);
            } else {
                ctx.ret_val(w.filter_val);
            }
            true
        }
        ("TreeWalker", "currentNode", Action::Get) => {
            let Some(w) = session.traversal.walkers.get(&receiver) else {
                ctx.throw_type_error("Illegal invocation");
                return true;
            };
            ret_node(session, ctx, Some(w.current));
            true
        }
        ("TreeWalker", "currentNode", Action::Set) => {
            let Some(&val) = args.first() else {
                ctx.throw_type_error("Missing argument.");
                return true;
            };
            let node_brand = *session.plan.classes.get("Node").unwrap_or(&0);
            ctx.inspect(
                val,
                node_brand,
                Box::new(move |session, ctx, fb| {
                    if !fb.ok() || !session.is_node(fb.id) {
                        ctx.throw_type_error("Failed to set 'currentNode': value is not a Node.");
                        return;
                    }
                    let Some(node) = session.dom.node_id(fb.id) else {
                        ctx.throw_type_error("Failed to set 'currentNode': value is not a Node.");
                        return;
                    };
                    if let Some(w) = session.traversal.walkers.get_mut(&receiver) {
                        w.current = node;
                    }
                    ctx.done();
                }),
            );
            true
        }
        ("TreeWalker", "parentNode", Action::Method) => {
            let Some(w) = session.traversal.walkers.get(&receiver) else {
                ctx.throw_type_error("Illegal invocation");
                return true;
            };
            let cur = w.current;
            step_walker_parent(session, ctx, receiver, cur);
            true
        }
        ("TreeWalker", "firstChild" | "lastChild", Action::Method) => {
            let Some(w) = session.traversal.walkers.get(&receiver) else {
                ctx.throw_type_error("Illegal invocation");
                return true;
            };
            let first = member == "firstChild";
            let child = if first {
                session.dom.tree.first_child_of(w.current)
            } else {
                session.dom.tree.last_child_of(w.current)
            };
            if let Some(c) = child {
                step_walker_children(session, ctx, receiver, first, c);
            } else {
                ret_node(session, ctx, None);
            }
            true
        }
        ("TreeWalker", "previousSibling" | "nextSibling", Action::Method) => {
            let Some(w) = session.traversal.walkers.get(&receiver) else {
                ctx.throw_type_error("Illegal invocation");
                return true;
            };
            let cur = w.current;
            step_walker_siblings(session, ctx, receiver, member == "nextSibling", cur);
            true
        }
        ("TreeWalker", "nextNode", Action::Method) => {
            let Some(w) = session.traversal.walkers.get(&receiver) else {
                ctx.throw_type_error("Illegal invocation");
                return true;
            };
            let cur = w.current;
            step_walker_next_node(session, ctx, receiver, cur, FILTER_ACCEPT);
            true
        }
        ("TreeWalker", "previousNode", Action::Method) => {
            let Some(w) = session.traversal.walkers.get(&receiver) else {
                ctx.throw_type_error("Illegal invocation");
                return true;
            };
            let cur = w.current;
            step_walker_prev_node(session, ctx, receiver, cur);
            true
        }
        ("NodeIterator", "root", Action::Get) => {
            let Some(it) = session.traversal.iterators.get(&receiver) else {
                ctx.throw_type_error("Illegal invocation");
                return true;
            };
            ret_node(session, ctx, Some(it.root));
            true
        }
        ("NodeIterator", "referenceNode", Action::Get) => {
            let Some(live) = session.dom.tree.iterator_get(receiver) else {
                ctx.throw_type_error("Illegal invocation");
                return true;
            };
            ret_node(session, ctx, Some(live.reference));
            true
        }
        ("NodeIterator", "pointerBeforeReferenceNode", Action::Get) => {
            let Some(live) = session.dom.tree.iterator_get(receiver) else {
                ctx.throw_type_error("Illegal invocation");
                return true;
            };
            let id = session.allocate_id();
            ctx.new_bool(id, live.pointer_before);
            ctx.drop_later(id);
            ctx.ret_val(id);
            true
        }
        ("NodeIterator", "whatToShow", Action::Get) => {
            let Some(what) = session
                .traversal
                .iterators
                .get(&receiver)
                .map(|it| it.what_to_show)
            else {
                ctx.throw_type_error("Illegal invocation");
                return true;
            };
            let id = session.allocate_id();
            ctx.new_number(id, f64::from(what));
            ctx.drop_later(id);
            ctx.ret_val(id);
            true
        }
        ("NodeIterator", "filter", Action::Get) => {
            let Some(it) = session.traversal.iterators.get(&receiver) else {
                ctx.throw_type_error("Illegal invocation");
                return true;
            };
            if it.filter_val == 0 {
                let id = session.allocate_id();
                ctx.new_null(id);
                ctx.drop_later(id);
                ctx.ret_val(id);
            } else {
                ctx.ret_val(it.filter_val);
            }
            true
        }
        ("NodeIterator", "nextNode" | "previousNode", Action::Method) => {
            let Some(live) = session.dom.tree.iterator_get(receiver) else {
                ctx.throw_type_error("Illegal invocation");
                return true;
            };
            let next = member == "nextNode";
            let cand = if next {
                if !live.pointer_before {
                    session
                        .dom
                        .tree
                        .tree_next_in_order(live.root, live.reference)
                } else {
                    Some(live.reference)
                }
            } else if live.pointer_before {
                session
                    .dom
                    .tree
                    .tree_prev_in_order(live.root, live.reference)
            } else {
                Some(live.reference)
            };
            if let Some(node) = cand {
                step_iterator(session, ctx, receiver, next, node, !next);
            } else {
                ret_node(session, ctx, None);
            }
            true
        }
        ("NodeIterator", "detach", Action::Method) => {
            ctx.done();
            true
        }
        ("MediaQueryList", "addListener" | "removeListener", Action::Method) => {
            let listener = args.first().copied().unwrap_or(0);
            if listener == 0 {
                ctx.done();
                return true;
            }
            let target_method = if member == "addListener" {
                "addEventListener"
            } else {
                "removeEventListener"
            };
            ctx.inspect(
                listener,
                u32::MAX,
                Box::new(move |session, ctx, fb| {
                    if matches!(fb.js_type, JsType::Undefined | JsType::Null) {
                        ctx.done();
                        return;
                    }
                    if !matches!(
                        fb.js_type,
                        JsType::Function
                            | JsType::Object
                            | JsType::Native
                            | JsType::Promise
                            | JsType::ArrayBuffer
                            | JsType::View
                            | JsType::Error
                    ) {
                        ctx.throw_type_error("Invalid EventListener argument.");
                        return;
                    }
                    let method_val = session.allocate_id();
                    ctx.get_prop(
                        receiver_val,
                        method_val,
                        target_method,
                        Box::new(move |session, ctx, fb2| {
                            ctx.drop_later(method_val);
                            if !fb2.ok() {
                                ctx.throw_val(method_val);
                                return;
                            }
                            let change_val = session.allocate_id();
                            ctx.new_utf8(change_val, "change");
                            ctx.drop_later(change_val);
                            let res_val = session.allocate_id();
                            ctx.call(
                                method_val,
                                receiver_val,
                                res_val,
                                vec![change_val, listener],
                                Box::new(move |_, ctx, fb3| {
                                    ctx.drop_later(res_val);
                                    if !fb3.ok() {
                                        ctx.throw_val(res_val);
                                    } else {
                                        ctx.done();
                                    }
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
