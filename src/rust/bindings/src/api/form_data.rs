//! FormData preserves an original File. Blob coercion and filename overrides
//! create a fresh File on each read, sharing the immutable bytes.
use crate::bridge::arguments::{
    Action, Arg, DataObject, Input, Inputs, Return, Session, result::ItemValue,
};
use pyv8c_web::{
    dom::tree::FormSubmitError,
    network::http::form_data::{self, FormData, FormValue},
    primitives::binary::Blob,
    primitives::values::Mode,
};

pub(crate) fn signature(owner: &str, key: &str, action: Action) -> Option<Inputs> {
    use Action::*;
    use Input::*;
    if owner != "FormData" {
        return None;
    }
    Some(match (key, action) {
        ("constructor", Construct) => &[
            Optional(&Native("HTMLFormElement"), None),
            Optional(&Nullable(&Native("HTMLElement")), Some("null")),
        ],
        ("append" | "set", Method) => &[Text, FormValue, Overload(&Optional(&Text, None))],
        ("delete" | "get" | "getAll" | "has", Method) => &[Text],
        ("keys" | "values" | "entries", Method) => &[],
        ("forEach", Method) => &[Callable],
        _ => return None,
    })
}

pub(crate) fn materialize_file(
    session: &mut Session,
    fd_id: u64,
    index: usize,
) -> Option<DataObject> {
    let FormValue::File {
        blob,
        filename,
        handle,
    } = &session
        .objects
        .typed::<FormData>(fd_id)?
        .entries()
        .get(index)?
        .value
    else {
        return None;
    };
    let brand = *session.plan.classes.get("File")?;
    if filename.is_some() || blob.file().is_none() {
        let file = blob.as_file(filename.as_deref().unwrap_or("blob"), None);
        return Some(DataObject {
            handle: session.insert(file.into_object()),
            brand,
        });
    }
    if let Some(handle) = *handle
        && session.objects.contains_key(&handle)
    {
        return Some(DataObject { handle, brand });
    }
    let handle = session.insert(blob.clone().into_object());
    if let FormValue::File { handle: slot, .. } = &mut session
        .objects
        .project_mut(fd_id, FormData::object_mut)?
        .entries_mut()
        .get_mut(index)?
        .value
    {
        *slot = Some(handle);
    }
    Some(DataObject { handle, brand })
}

fn entry_item(session: &mut Session, fd_id: u64, index: usize) -> Option<ItemValue> {
    let is_file = matches!(
        session
            .objects
            .typed::<FormData>(fd_id)?
            .entries()
            .get(index)?
            .value,
        FormValue::File { .. }
    );
    if is_file {
        return Some(ItemValue::Object(materialize_file(session, fd_id, index)?));
    }
    match &session
        .objects
        .typed::<FormData>(fd_id)?
        .entries()
        .get(index)?
        .value
    {
        FormValue::Text(s) => Some(ItemValue::Text(s.clone())),
        FormValue::File { .. } => None,
    }
}

pub(crate) fn execute(
    session: &mut Session,
    key: &str,
    action: Action,
    receiver: u64,
    args: &[Arg<'_>],
) -> Option<Return> {
    if action == Action::Construct {
        let [form_arg, submitter_arg] = args else {
            return None;
        };
        let (fd, form_for_event) = match form_arg {
            Arg::Missing | Arg::ExplicitUndefined => (FormData::new(), None),
            Arg::Handle(form_id) => {
                if let Some(form_node) = session.dom.node_id(*form_id)
                    && session.effects.constructing_form.contains(&form_node)
                {
                    return Some(Return::Exception(
                        "InvalidStateError",
                        "Failed to construct 'FormData': The form is already constructing an entry list.",
                    ));
                }
                let submitter_id = match submitter_arg {
                    Arg::Handle(0) | Arg::Missing | Arg::ExplicitUndefined => None,
                    Arg::Handle(id) => Some(*id),
                    _ => return None,
                };
                match session.dom.form_data_entries(*form_id, submitter_id) {
                    Ok(entries) => (FormData::from_entries(entries), Some(*form_id)),
                    Err(FormSubmitError::InvalidSubmitter) => {
                        return Some(Return::TypeError(
                            "The specified element is not a submit button.",
                        ));
                    }
                    Err(FormSubmitError::NotOwned) => {
                        return Some(Return::Exception(
                            "NotFoundError",
                            "The specified element is not owned by this form element.",
                        ));
                    }
                }
            }
            _ => return None,
        };
        if let Some(form_handle) = form_for_event {
            let fd_handle = session.insert(fd.object());
            crate::api::html::forms::queue_formdata_event(session, form_handle, fd_handle);
            return Some(Return::Bound(fd_handle));
        }
        return Some(Return::Bind(fd.object()));
    }
    Some(match (key, args) {
        ("append" | "set", [Arg::Text(name), value, filename]) => {
            let name = String::from_utf16_lossy(name);
            let is_append = key == "append";
            match (value, filename) {
                (Arg::Text(text), Arg::Missing) => {
                    let val = String::from_utf16_lossy(text);
                    let fd = session
                        .objects
                        .project_mut(receiver, FormData::object_mut)?;
                    if is_append {
                        fd.append_text(name, val);
                    } else {
                        fd.set_text(name, val);
                    }
                }
                (Arg::Text(_), _) => {
                    return Some(Return::TypeError("parameter 2 is not of type 'Blob'."));
                }
                (Arg::Handle(blob_id), Arg::Missing | Arg::ExplicitUndefined) => {
                    let blob = Blob::get(session.objects.get(blob_id)?)?.clone();
                    let fd = session
                        .objects
                        .project_mut(receiver, FormData::object_mut)?;
                    if is_append {
                        fd.append_file(name, &blob, None, Some(*blob_id));
                    } else {
                        fd.set_file(name, &blob, None, Some(*blob_id));
                    }
                }
                (Arg::Handle(blob_id), Arg::Text(fname)) => {
                    let blob = Blob::get(session.objects.get(blob_id)?)?.clone();
                    let fname = String::from_utf16_lossy(fname);
                    let fd = session
                        .objects
                        .project_mut(receiver, FormData::object_mut)?;
                    if is_append {
                        fd.append_file(name, &blob, Some(&fname), None);
                    } else {
                        fd.set_file(name, &blob, Some(&fname), None);
                    }
                }
                _ => return None,
            }
            Return::Undefined
        }
        ("delete", [Arg::Text(name)]) => {
            let name = String::from_utf16_lossy(name);
            session
                .objects
                .project_mut(receiver, FormData::object_mut)?
                .delete(&name);
            Return::Undefined
        }
        ("has", [Arg::Text(name)]) => {
            let name = String::from_utf16_lossy(name);
            Return::Boolean(session.objects.typed::<FormData>(receiver)?.has(&name))
        }
        ("get", [Arg::Text(name)]) => {
            let name = String::from_utf16_lossy(name);
            let idx = session
                .objects
                .typed::<FormData>(receiver)?
                .entries()
                .iter()
                .position(|e| e.name == name);
            let Some(idx) = idx else {
                return Some(Return::Null);
            };
            match entry_item(session, receiver, idx)? {
                ItemValue::Text(s) => Return::Text(s.encode_utf16().collect()),
                ItemValue::Object(obj) => Return::Object(obj.handle),
            }
        }
        ("getAll", [Arg::Text(name)]) => {
            let name = String::from_utf16_lossy(name);
            let indices: Vec<usize> = session
                .objects
                .typed::<FormData>(receiver)?
                .entries()
                .iter()
                .enumerate()
                .filter_map(|(i, e)| (e.name == name).then_some(i))
                .collect();
            let mut items = Vec::with_capacity(indices.len());
            for idx in indices {
                items.push(entry_item(session, receiver, idx)?);
            }
            Return::Items(items)
        }
        ("keys", []) => Return::Iterator(form_data::cursor(Mode::Keys)),
        ("values", []) => Return::Iterator(form_data::cursor(Mode::Values)),
        ("entries", []) => Return::Iterator(form_data::cursor(Mode::Entries)),
        ("forEach", []) => Return::ForEach(form_data::cursor(Mode::Entries)),
        _ => return None,
    })
}
