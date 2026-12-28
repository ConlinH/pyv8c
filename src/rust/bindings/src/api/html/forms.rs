use crate::api::dom::Invocation;
pub(crate) fn dom_signature(
    owner: &str,
    key: &str,
    action: pyv8c_web::Action,
) -> Option<&'static [pyv8c_web::protocol::service::Param]> {
    use pyv8c_web::Action;
    match (owner, key, action) {
        (
            "HTMLInputElement"
            | "HTMLTextAreaElement"
            | "HTMLSelectElement"
            | "HTMLButtonElement"
            | "HTMLFieldSetElement",
            "validity",
            Action::Get,
        ) => Some(&[]),
        (
            "ValidityState",
            "badInput" | "customError" | "patternMismatch" | "rangeOverflow" | "rangeUnderflow"
            | "stepMismatch" | "tooLong" | "tooShort" | "typeMismatch" | "valid" | "valueMissing",
            Action::Get,
        ) => Some(&[]),
        _ => None,
    }
}

impl crate::runtime::session::Session {
    pub(crate) fn validity_value(
        &mut self,
        call: Invocation<'_>,
    ) -> Option<crate::bridge::service::Output> {
        use crate::bridge::service::*;
        let receiver = call.receiver;
        let key = self.plan.name(call.key);
        if key == "validity" {
            let node = *self.dom.graph.nodes.get(&receiver)?;
            return self.expose_validity(node, receiver);
        }
        let node = *self.dom.graph.validity_states.get(&receiver)?;
        let flag = self.dom.tree.validity(node).flag(key)?;
        self.output(Value::Bool(flag))
    }
}
use crate::api::events::{Continuation, Kind, Output};
use crate::bridge::commands;
use crate::runtime::session::Session;
pub(crate) fn invoke(
    session: &mut Session,
    key: &str,
    owner: &str,
    receiver: u64,
    values: &[u64],
) -> Option<Output> {
    let plan = &session.plan;
    if owner == "HTMLFormElement" && key == "reset" {
        let form_node = session.dom.node_id(receiver)?;
        if !session.effects.resetting.insert(form_node) {
            return Some(Output::default());
        }
        return Some(
            session
                .effects
                .dispatch_command(receiver, c"reset".as_ptr()),
        );
    }
    if key == "checkValidity" || key == "reportValidity" {
        let node = session.dom.node_id(receiver)?;
        if owner == "HTMLFormElement" {
            let invalid = session.dom.tree.invalid_controls(node);
            if invalid.is_empty() {
                return Some(Output::boolean(true));
            }
            session.dom.clear_links();
            let mut cmds = Vec::new();
            let ev_brand = *plan.classes.get("Event")?;
            for inv_node in invalid {
                let Some(inv_handle) = session.expose_node_handle(inv_node) else {
                    continue;
                };
                let ev_obj = pyv8c_web::runtime::events::event(
                    &"invalid".encode_utf16().collect::<Vec<_>>(),
                    false,
                    true,
                    false,
                    false,
                );
                let ev_id = session.insert(ev_obj);
                cmds.push(commands::create_cmd(ev_brand, ev_id));
                cmds.push(commands::dispatch_event_cmd(inv_handle, ev_id));
            }
            session.queue_data_links();
            let mut out = session.effects.store_commands(cmds);
            out.set_handler(1);
            out.value = 0;
            return Some(out);
        }
        if !session.dom.tree.will_validate(node) || session.dom.tree.validity(node).valid() {
            return Some(Output::boolean(true));
        }
        let ev_brand = *plan.classes.get("Event")?;
        let ev_obj = pyv8c_web::runtime::events::event(
            &"invalid".encode_utf16().collect::<Vec<_>>(),
            false,
            true,
            false,
            false,
        );
        let ev_id = session.insert(ev_obj);
        let cmds = vec![
            commands::create_cmd(ev_brand, ev_id),
            commands::dispatch_event_cmd(receiver, ev_id),
        ];
        let mut out = session.effects.store_commands(cmds);
        out.set_handler(1);
        out.value = 0;
        return Some(out);
    }
    if owner == "HTMLFormElement" && key == "requestSubmit" {
        let form_node = session.dom.node_id(receiver)?;
        let submitter_handle = values.first().copied().unwrap_or(0);
        let submitter_node = if submitter_handle != 0 {
            let sn = session.dom.node_id(submitter_handle)?;
            if let Err(err) = session.dom.tree.validate_submitter(form_node, sn) {
                let (name, msg) = match err {
                    pyv8c_web::dom::tree::FormSubmitError::InvalidSubmitter => {
                        ("TypeError", "The specified element is not a submit button.")
                    }
                    pyv8c_web::dom::tree::FormSubmitError::NotOwned => (
                        "NotFoundError",
                        "The specified element is not owned by this form element.",
                    ),
                };
                if name == "TypeError" {
                    return None;
                }
                let ex =
                    pyv8c_web::primitives::exception::DomException::new(msg.into(), name.into());
                return Some(Output {
                    kind: Kind::Throw,
                    length: *plan.classes.get("DOMException")? as usize,
                    value: session.insert(ex.into_object()),
                    ..Default::default()
                });
            }
            Some(sn)
        } else {
            None
        };
        if !session.dom.tree.connected(form_node) {
            return Some(Output::default());
        }
        if !session.dom.tree.form_no_validate(form_node, submitter_node) {
            let invalid = session.dom.tree.invalid_controls(form_node);
            if !invalid.is_empty() {
                session.dom.clear_links();
                let ev_brand = *plan.classes.get("Event")?;
                let mut cmds = Vec::new();
                for inv_node in invalid {
                    let Some(inv_handle) = session.expose_node_handle(inv_node) else {
                        continue;
                    };
                    let ev_obj = pyv8c_web::runtime::events::event(
                        &"invalid".encode_utf16().collect::<Vec<_>>(),
                        false,
                        true,
                        false,
                        false,
                    );
                    let ev_id = session.insert(ev_obj);
                    cmds.push(commands::create_cmd(ev_brand, ev_id));
                    cmds.push(commands::dispatch_event_cmd(inv_handle, ev_id));
                }
                session.queue_data_links();
                return Some(session.effects.store_commands(cmds));
            }
        }
        let sub_brand = *plan.classes.get("SubmitEvent")?;
        let mut sub_ev = pyv8c_web::runtime::events::event_with_interface(
            "SubmitEvent",
            Some("Event"),
            &"submit".encode_utf16().collect::<Vec<_>>(),
            true,
            true,
            false,
        );
        if let Some(ev) = pyv8c_web::runtime::events::state_mut(&mut sub_ev) {
            ev.submitter = submitter_handle;
        }
        let ev_id = session.insert(sub_ev);
        let cont = session.effects.alloc_cont(Continuation::RequestSubmit {
            form_handle: receiver,
            submitter_handle,
        });
        let cmds = vec![
            commands::create_cmd(sub_brand, ev_id),
            commands::dispatch_event_cmd(receiver, ev_id),
            commands::continue_cmd(cont),
        ];
        return Some(session.effects.store_commands(cmds));
    }
    if owner == "HTMLFormElement" && key == "submit" {
        let form_node = session.dom.node_id(receiver)?;
        if !session.dom.tree.connected(form_node) {
            return Some(Output::default());
        }
        let cmds = build_formdata_event_commands(session, receiver, 0)?;
        return Some(session.effects.store_commands(cmds));
    }
    None
}
pub(crate) fn build_formdata_event_commands(
    session: &mut Session,
    form_handle: u64,
    submitter_handle: u64,
) -> Option<Vec<commands::Command>> {
    let form_node = session.dom.node_id(form_handle)?;
    let entries = session
        .dom
        .form_data_entries(
            form_handle,
            (submitter_handle != 0).then_some(submitter_handle),
        )
        .ok()?;
    let fd = pyv8c_web::network::http::form_data::FormData::from_entries(entries);
    let fd_brand = *session.plan.classes.get("FormData")?;
    let fd_id = session.insert(fd.object());
    let fde_brand = *session.plan.classes.get("FormDataEvent")?;
    let fde_obj = pyv8c_web::runtime::events::event_with_interface(
        "FormDataEvent",
        Some("Event"),
        &"formdata".encode_utf16().collect::<Vec<_>>(),
        true,
        false,
        false,
    );
    let fde_id = session.insert(fde_obj);
    let cont = session
        .effects
        .alloc_cont(Continuation::ClearConstructingForm(form_node));
    session.effects.constructing_form.insert(form_node);
    Some(vec![
        commands::create_cmd(fd_brand, fd_id),
        commands::create_cmd(fde_brand, fde_id),
        commands::store_object_cmd(fd_brand, fde_id, fd_id),
        commands::dispatch_event_cmd(form_handle, fde_id),
        commands::continue_cmd(cont),
    ])
}

pub(crate) fn queue_formdata_event(session: &mut Session, form_handle: u64, fd_handle: u64) {
    let Some(form_node) = session.dom.node_id(form_handle) else {
        return;
    };
    let Some(&fde_brand) = session.plan.classes.get("FormDataEvent") else {
        return;
    };
    let Some(&fd_brand) = session.plan.classes.get("FormData") else {
        return;
    };
    let fde_obj = pyv8c_web::runtime::events::event_with_interface(
        "FormDataEvent",
        Some("Event"),
        &"formdata".encode_utf16().collect::<Vec<_>>(),
        true,
        false,
        false,
    );
    let fde_id = session.insert(fde_obj);
    let cont = session
        .effects
        .alloc_cont(Continuation::ClearConstructingForm(form_node));
    session.effects.constructing_form.insert(form_node);
    session.objects.track_effects(fd_handle);
    session.effects.queue_related_commands(
        fd_handle,
        vec![
            commands::create_cmd(fde_brand, fde_id),
            commands::store_object_cmd(fd_brand, fde_id, fd_handle),
            commands::dispatch_event_cmd(form_handle, fde_id),
            commands::continue_cmd(cont),
        ],
    );
}

impl crate::runtime::dom::DomState {
    pub(crate) fn reset_form(&mut self, node: pyv8c_web::dom::tree::NodeId) {
        self.tree.reset_form(node);
    }
    pub(crate) fn form_data_entries(
        &self,
        form_handle: u64,
        submitter_handle: Option<u64>,
    ) -> Result<
        Vec<pyv8c_web::network::http::form_data::FormEntry>,
        pyv8c_web::dom::tree::FormSubmitError,
    > {
        let Some(&form) = self.graph.nodes.get(&form_handle) else {
            return Err(pyv8c_web::dom::tree::FormSubmitError::NotOwned);
        };
        let submitter = submitter_handle.and_then(|h| self.graph.nodes.get(&h).copied());
        self.tree.form_data_entries(form, submitter)
    }
}
