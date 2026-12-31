//! Effect adapters own no V8 values: callbacks and wrapper associations stay in V8.
use crate::runtime::objects::Cleanup;
pub(crate) mod abort;
pub(crate) mod rejections;
use crate::bridge::commands::{self, Command, Op};
use crate::diagnostics::{Reporter, runtime_log};

pub(crate) use abort::{aborted, attach, deadline, retire, take_due};
use pyv8c_web::{
    Action,
    runtime::events::{Dispatch, Source, Step},
};
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(crate) struct Effects {
    // Commands are borrowed until V8 copies the batch before reentry.
    commands: Vec<Command>,
    pending_commands: HashMap<u64, Vec<Command>>,
    next_callback: u64,
    next_cont: u64,
    pub(crate) signals: abort::Signals,
    dispatches: HashMap<u64, Dispatch>,
    composed_path_buf: Vec<u64>,
    pending_resets: HashMap<u64, u64>,
    pub(crate) resetting: HashSet<pyv8c_web::dom::tree::NodeId>,
    pub(crate) clicking: HashSet<pyv8c_web::dom::tree::NodeId>,
    pub(crate) constructing_form: HashSet<pyv8c_web::dom::tree::NodeId>,
    continuations: HashMap<u64, Continuation>,
    tasks: HashMap<u64, (u32, Vec<Command>)>,
    serialized_payloads: HashMap<u64, (Option<Vec<u8>>, u64)>,
    payload_buf: Vec<u8>,
    text_buf: Vec<u16>,
}

pub(crate) enum Continuation {
    ClearConstructingForm(pyv8c_web::dom::tree::NodeId),
    RequestSubmit {
        form_handle: u64,
        submitter_handle: u64,
    },
    Click {
        node: pyv8c_web::dom::tree::NodeId,
        handle: u64,
        saved: Option<(
            Option<bool>,
            bool,
            bool,
            Option<pyv8c_web::dom::tree::NodeId>,
        )>,
        was_toggle: bool,
        trusted: bool,
    },
    Input(crate::api::input::InputCont),
}

impl Effects {
    pub(crate) fn store_commands(&mut self, cmds: Vec<Command>) -> Output {
        self.commands = cmds;
        Output::slice(Kind::Commands, &self.commands)
    }
    pub(crate) fn queue_related_commands(&mut self, owner: u64, cmds: Vec<Command>) {
        self.pending_commands.insert(owner, cmds);
    }
    pub(crate) fn has_pending_commands(&self, owner: u64) -> bool {
        self.pending_commands.contains_key(&owner)
    }
    pub(crate) fn dispatch_command(
        &mut self,
        object: u64,
        name: *const std::ffi::c_char,
    ) -> Output {
        self.commands.clear();
        self.commands
            .push(commands::dispatch_name_cmd(object, name));
        Output::slice(Kind::Commands, &self.commands)
    }
    pub(crate) fn release(&mut self, id: u64) {
        self.pending_commands.remove(&id);
        self.dispatches.remove(&id);
        self.pending_resets.remove(&id);
        self.serialized_payloads.remove(&id);
        self.signals.release(id);
    }
    pub(crate) fn queue_task(&mut self, realm: u32, cmds: Vec<Command>) -> u64 {
        self.next_cont = self.next_cont.wrapping_add(1).max(1);
        let id = self.next_cont;
        self.tasks.insert(id, (realm, cmds));
        id
    }
    pub(crate) fn set_serialized_payload(&mut self, obj: u64, bytes: Option<Vec<u8>>, token: u64) {
        self.serialized_payloads.insert(obj, (bytes, token));
    }
    pub(crate) fn retire_realm(&mut self, realm: u32) {
        self.tasks.retain(|_, (owner, _)| *owner != realm);
    }
    pub(crate) fn alloc_cont(&mut self, cont: Continuation) -> u64 {
        self.next_cont = self.next_cont.wrapping_add(1).max(1);
        let id = self.next_cont;
        self.continuations.insert(id, cont);
        id
    }
    pub(crate) fn alloc_input_cont(&mut self, cont: crate::api::input::InputCont) -> u64 {
        self.alloc_cont(Continuation::Input(cont))
    }
    pub(crate) fn click_cont(
        &mut self,
        node: pyv8c_web::dom::tree::NodeId,
        handle: u64,
        saved: Option<(
            Option<bool>,
            bool,
            bool,
            Option<pyv8c_web::dom::tree::NodeId>,
        )>,
        was_toggle: bool,
        trusted: bool,
    ) -> u64 {
        self.alloc_cont(Continuation::Click {
            node,
            handle,
            saved,
            was_toggle,
            trusted,
        })
    }
}

use crate::{reply, runtime::session::Session};
use pyv8c_web::runtime::events::{self, Listener};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    slice,
};

pub(crate) use crate::bridge::effects::{Args, Kind, Output};
mod dispatch;
mod errors;
mod event;
mod path;
mod target;
use crate::api::html::{activation, focus, forms};
use dispatch::dispatch;
pub(crate) use dispatch::resume;
#[derive(Clone, Copy)]
pub(crate) enum Effect {
    Event,
    Handler,
    Listener,
    Abort,
    Registry,
    Observer,
    Forms,
    Click,
    Focus,
    Timer,
    Super,
}

pub(crate) fn begin(
    session: &mut Session,
    slot: u32,
    args: &Args,
    text: &[u16],
    values: &[u64],
) -> Option<Output> {
    let plan = session.plan.clone();
    let index = plan.slots.get(slot as usize)?;
    let call = plan.calls.get(slot as usize)?;
    let crate::Target::Effect(effect) = call.target else {
        return None;
    };
    let owner = plan.name(plan.interfaces.get(index.owner as usize)?.name);
    let key = plan.name(index.member);
    let receiver = args.receiver;
    match effect {
        Effect::Observer => crate::api::dom::mutation_observer::operation(
            session,
            key,
            receiver,
            args.argument,
            args.bits,
            args.present,
            text,
        ),
        Effect::Handler => {
            let name = key.strip_prefix("on")?;
            let (target_handle, forwarded) =
                if matches!(owner, "HTMLBodyElement" | "HTMLFrameSetElement")
                    && matches!(
                        name,
                        "popstate" | "hashchange" | "unhandledrejection" | "rejectionhandled"
                    )
                {
                    let Some(node) = session.dom.node_id(receiver) else {
                        return Some(if call.action == Action::Get {
                            Output::new(Kind::Handler, 0)
                        } else {
                            Output::default()
                        });
                    };
                    let doc = session.dom.tree.document(node);
                    let Some(realm) = session.dom.loading.owner(doc) else {
                        return Some(if call.action == Action::Get {
                            Output::new(Kind::Handler, 0)
                        } else {
                            Output::default()
                        });
                    };
                    let Some((window_handle, _)) =
                        session.timelines.get(&realm).and_then(|t| t.window)
                    else {
                        return Some(if call.action == Action::Get {
                            Output::new(Kind::Handler, 0)
                        } else {
                            Output::default()
                        });
                    };
                    (window_handle, window_handle)
                } else {
                    (receiver, 0)
                };
            let mut output =
                target::handler(session, target_handle, name, call.action, args.present != 0)?;
            if forwarded != 0 {
                output.related = forwarded;
            }
            if name == "message" && args.present != 0 {
                session.messages.start(target_handle);
            }
            Some(output)
        }
        Effect::Registry => session.custom_elements_effect(
            owner,
            key,
            receiver,
            u32::try_from(args.argument).ok()?,
            args.callback,
            text,
        ),
        Effect::Forms => forms::invoke(session, key, owner, receiver, values),
        Effect::Click => activation::click(session, receiver),
        Effect::Focus => focus::invoke(session, key, receiver),
        Effect::Abort => abort::operation(session, owner, key, args, values),
        Effect::Timer => crate::api::timers::invoke(session, key, args),
        Effect::Listener => target::invoke(session, key, args, text),
        Effect::Event => event::invoke(session, owner, key, call.action, args, text, values),
        // HTMLElement super construction has its own engine continuation.
        Effect::Super => None,
    }
}
#[unsafe(no_mangle)]
extern "C" fn bindings_effect_task(session: &mut Session, id: u64, out: *mut Output) -> bool {
    reply(out, || {
        let (_, cmds) = session.effects.tasks.remove(&id)?;
        Some(session.effects.store_commands(cmds))
    })
}
#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_serialized_payload(
    session: &mut Session,
    object: u64,
    bytes: *mut *const u8,
    len: *mut usize,
    token: *mut u64,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        let Some((opt_bytes, tok)) = session.effects.serialized_payloads.remove(&object) else {
            return false;
        };
        if bytes.is_null() || len.is_null() || token.is_null() {
            return false;
        }
        session.effects.payload_buf.clear();
        if let Some(data) = opt_bytes {
            session.effects.payload_buf = data;
        }
        unsafe {
            *bytes = if session.effects.payload_buf.is_empty() {
                std::ptr::null()
            } else {
                session.effects.payload_buf.as_ptr()
            };
            *len = session.effects.payload_buf.len();
            *token = tok;
        }
        true
    }))
    .unwrap_or(false)
}
#[unsafe(no_mangle)]
extern "C" fn bindings_effect_continue(
    session: &mut Session,
    token: u64,
    accepted: bool,
    out: *mut Output,
) -> bool {
    reply(out, || {
        let cont = session.effects.continuations.remove(&token)?;
        match cont {
            Continuation::ClearConstructingForm(form_node) => {
                session.effects.constructing_form.remove(&form_node);
                Some(Output::default())
            }
            Continuation::RequestSubmit {
                form_handle,
                submitter_handle,
            } => {
                if !accepted {
                    return Some(Output::default());
                }
                let cmds =
                    forms::build_formdata_event_commands(session, form_handle, submitter_handle)?;
                Some(session.effects.store_commands(cmds))
            }
            Continuation::Click {
                node,
                handle,
                saved,
                was_toggle,
                trusted,
            } => activation::finish(session, accepted, node, handle, saved, was_toggle, trusted),
            Continuation::Input(step) => crate::api::input::continue_step(session, step, accepted),
        }
    })
}
#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_lifecycle(
    session: *mut Session,
    target: u64,
    name: *const std::ffi::c_char,
    bubbles: bool,
    out: *mut Output,
) -> bool {
    reply(out, || {
        let session = unsafe { session.as_mut() }?;
        if name.is_null() {
            return None;
        }
        let name = unsafe { std::ffi::CStr::from_ptr(name) }.to_str().ok()?;
        let cancelable = name == "reset";
        let mut event = pyv8c_web::runtime::events::event(
            &name.encode_utf16().collect::<Vec<_>>(),
            bubbles || cancelable,
            cancelable,
            false,
            false,
        );
        if name != "readystatechange"
            && let Some((loaded, total)) = crate::api::fetch::xhr::progress(session, target)
        {
            event = pyv8c_web::runtime::events::progress(
                event,
                pyv8c_web::runtime::events::Progress {
                    computable: total.is_some(),
                    loaded: loaded as f64,
                    total: total.unwrap_or_default() as f64,
                },
            );
        }
        let interface = *session.plan.classes.get(event.interface())?;
        let id = session.insert(event);
        if cancelable {
            session.effects.pending_resets.insert(id, target);
        }
        let Some(mut result) = dispatch(session, target, id, Source::Host) else {
            session.objects.take_value(&id);
            if let Some(form_handle) = session.effects.pending_resets.remove(&id)
                && let Some(form_node) = session.dom.node_id(form_handle)
            {
                session.effects.resetting.remove(&form_node);
            }
            return None;
        };
        result.length = interface as usize;
        Some(result)
    })
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_global(session: *mut Session, realm: u32) -> u64 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(session) = (unsafe { session.as_mut() }) else {
            return 0;
        };
        if !session.timelines.contains_key(&realm) {
            return 0;
        }
        let brand = if session.messages.worker().is_some() {
            "DedicatedWorkerGlobalScope"
        } else {
            "EventTarget"
        };
        let handle = session.insert_owned(
            Cleanup::Message,
            pyv8c_web::runtime::events::target_for(brand),
        );
        session.messages.open(realm, handle);
        handle
    }))
    .unwrap_or(0)
}

#[unsafe(no_mangle)]
extern "C" fn bindings_related(s: &mut Session, owner: u64, out: *mut Output) -> bool {
    reply(out, || {
        if s.is_canvas_context(owner) {
            let (removed, added) = s.canvas_gradient_diff(owner);
            let batch = &mut s.effects.commands;
            batch.clear();
            batch.extend(
                removed
                    .into_iter()
                    .map(|id| Command::new(Op::Unlink, owner, id)),
            );
            batch.extend(
                added
                    .into_iter()
                    .map(|id| Command::new(Op::Link, owner, id)),
            );
            return Some(Output::slice(Kind::Commands, batch));
        }
        if let Some(cmds) = s.effects.pending_commands.remove(&owner) {
            return Some(s.effects.store_commands(cmds));
        }
        if let Some(out) = s.media_query_related(owner) {
            return Some(out);
        }
        abort::related(s, owner)
    })
}
