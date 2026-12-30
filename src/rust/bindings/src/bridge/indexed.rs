//! Virtual keys use the same backing objects as the corresponding methods.
//! An existence check returns exceptions but never allocates a value wrapper.
use crate::bridge::service::{Argument, DomException, Input, Kind, Output, Session, Value, tag};
use crate::diagnostics::Reporter;
use pyv8c_web::runtime::storage::Storage;

enum Property<'a> {
    Index(u32),
    Name(&'a [u16]),
}
fn revoked(s: &mut Session, handle: u64, out: &mut Output) -> Option<bool> {
    if !s.objects.get(&handle).is_some_and(Storage::revoked) {
        return Some(false);
    }
    *out = s.output(Value::Throw(DomException::new(
        crate::api::storage::UNAVAILABLE.into(),
        "SecurityError".into(),
    )))?;
    Some(true)
}
fn get(
    s: &mut Session,
    handle: u64,
    key: Property<'_>,
    read: bool,
    out: &mut Output,
) -> Option<()> {
    if revoked(s, handle, out)? {
        return Some(());
    }
    let state = &mut s.dom;
    if read {
        state.graph.links.clear();
    }
    let mut reply = if s.navigator.is_list(handle) {
        let key = match key {
            Property::Index(i) => Argument::Index(i),
            Property::Name(name) => Argument::Text(String::from_utf16(name).ok()?),
        };
        let reply = s.plugin_item(handle, &key, read)?;
        if !read {
            return Some(());
        }
        reply
    } else if let Some(area) = s.objects.get(&handle).and_then(Storage::area) {
        let index;
        let units = match key {
            Property::Index(i) => {
                index = i.to_string().encode_utf16().collect::<Vec<_>>();
                &index
            }
            Property::Name(name) => name,
        };
        let text = area.get(units)?;
        if !read {
            return Some(());
        }
        state.output.clear();
        state.output.extend_from_slice(text);
        Output {
            kind: Kind::String,
            ptr: state.output.as_ptr(),
            len: state.output.len(),
            ..Default::default()
        }
    } else if let Some(&elem) = state.graph.named_maps.get(&handle) {
        let attr_id = match key {
            Property::Index(i) => state.tree.materialize_attr(elem, i)?,
            Property::Name(name) => state
                .tree
                .get_attr_node(elem, &String::from_utf16_lossy(name))?,
        };
        if !read {
            return Some(());
        }
        s.output(Value::Node(attr_id))?
    } else if let Some(files) = state.graph.file_lists.get(&handle) {
        let Property::Index(i) = key else {
            return None;
        };
        let blob = files.get(i as usize)?.clone();
        if !read {
            return Some(());
        }
        let brand = s.class_id("File")?;
        let obj_id = s.insert(blob.into_object());
        Output {
            kind: Kind::Object,
            brand,
            handle: obj_id,
            ..Default::default()
        }
    } else if let Some(&node) = state.graph.class_lists.get(&handle) {
        let Property::Index(i) = key else {
            return None;
        };
        let token = state.tree.class_tokens(node).into_iter().nth(i as usize)?;
        if !read {
            return Some(());
        }
        state.output.clear();
        state.output.extend(token.encode_utf16());
        Output {
            kind: Kind::String,
            ptr: state.output.as_ptr(),
            len: state.output.len(),
            ..Default::default()
        }
    } else if let Some(&node) = state.graph.datasets.get(&handle) {
        let name = match key {
            Property::Index(i) => i.to_string(),
            Property::Name(units) => String::from_utf16_lossy(units),
        };
        let value = state.tree.dataset_get(node, &name)?;
        if !read {
            return Some(());
        }
        state.output.clear();
        state.output.extend(value.encode_utf16());
        Output {
            kind: Kind::String,
            ptr: state.output.as_ptr(),
            len: state.output.len(),
            ..Default::default()
        }
    } else if let Some(list) = state.graph.collections.get_mut(&handle) {
        let val = match key {
            Property::Index(i) => Value::Node(list.item(&state.tree, i)?),
            Property::Name(name) => {
                list.named_value(&state.tree, &String::from_utf16_lossy(name))?
            }
        };
        if !read {
            return Some(());
        }
        s.output(val)?
    } else if let Some(&node) = state.graph.nodes.get(&handle) {
        let val = if state.tree[node].kind == 9 {
            let realm = state.loading.owner(node)?;
            let name = match key {
                Property::Index(i) => i.to_string(),
                Property::Name(units) => String::from_utf16(units).ok()?,
            };
            if let Some(child) = state.named_child(realm, &name) {
                *out = Output {
                    kind: Kind::Window,
                    handle: child.into(),
                    ..Default::default()
                };
                return Some(());
            }
            state.tree.window_named_item(node, &name)?
        } else if state.tree.is_html_tag(node, "form") {
            match key {
                Property::Index(i) => Value::Node(state.tree.form_control_at(node, i)?),
                Property::Name(name) => {
                    let name = String::from_utf16_lossy(name);
                    if !read {
                        return state
                            .tree
                            .form_has_named_property(node, &name)
                            .then_some(());
                    }
                    state.tree.form_named_property(node, &name, true)?
                }
            }
        } else if state.tree.is_html_tag(node, "select") {
            let Property::Index(i) = key else {
                return None;
            };
            Value::Node(state.tree.select_option_at(node, i)?)
        } else {
            return None;
        };
        if !read {
            return Some(());
        }
        s.output(val)?
    } else if !read {
        return match key {
            Property::Index(i) => {
                (f64::from(i) < s.style_keys(handle, false)?.number).then_some(())
            }
            Property::Name(name) => s
                .style_supports(handle, &String::from_utf16_lossy(name))
                .then_some(()),
        };
    } else {
        match key {
            Property::Index(i) => s.style_index(handle, i)?,
            Property::Name(name) => s.style_named(handle, &String::from_utf16_lossy(name), None)?,
        }
    };
    s.finish_links(&mut reply)?;
    *out = reply;
    Some(())
}
unsafe fn units<'a>(data: *const u16, len: usize) -> Option<&'a [u16]> {
    if len == 0 {
        return Some(&[]);
    }
    if data.is_null() || len > i32::MAX as usize {
        return None;
    }
    Some(unsafe { std::slice::from_raw_parts(data, len) })
}
#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_index(
    s: &mut Session,
    handle: u64,
    index: u32,
    read: bool,
    out: &mut Output,
) -> bool {
    Reporter::for_session(s)
        .optional("index", || {
            get(s, handle, Property::Index(index), read, out)
        })
        .is_some()
}
#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_named(
    s: &mut Session,
    handle: u64,
    name: *const u16,
    len: usize,
    read: bool,
    out: &mut Output,
) -> bool {
    Reporter::for_session(s)
        .optional("property", || {
            let name = unsafe { units(name, len) }?;
            get(s, handle, Property::Name(name), read, out)
        })
        .is_some()
}
#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_set_named(
    s: &mut Session,
    handle: u64,
    name: *const u16,
    len: usize,
    input: &Input,
    out: &mut Output,
) -> bool {
    Reporter::for_session(s)
        .optional("property", || {
            let name = unsafe { units(name, len) }?;
            if revoked(s, handle, out)? {
                return Some(());
            }
            let stored = if let Some(mut area) = s.objects.get(&handle).and_then(Storage::area) {
                Some(match input.tag {
                    tag::MISSING => {
                        area.remove(name);
                        true
                    }
                    tag::NULL => {
                        area.set(name, &[b'n' as u16, b'u' as u16, b'l' as u16, b'l' as u16])
                    }
                    tag::TEXT => area.set(name, unsafe { units(input.ptr, input.len as usize) }?),
                    _ => return None,
                })
            } else {
                None
            };
            if let Some(ok) = stored {
                *out = if ok {
                    Output::default()
                } else {
                    s.output(Value::Throw(DomException::new(
                        crate::api::storage::QUOTA_ERROR.into(),
                        "QuotaExceededError".into(),
                    )))?
                };
                return Some(());
            }
            if let Some(&node) = s.dom.graph.datasets.get(&handle) {
                let key = String::from_utf16_lossy(name);
                s.dom.graph.links.clear();
                let res = match input.tag {
                    tag::MISSING => {
                        s.dom.tree.dataset_delete(node, &key);
                        Ok(())
                    }
                    tag::NULL => s.dom.tree.dataset_set(node, &key, "null"),
                    tag::TEXT => {
                        let val = String::from_utf16_lossy(unsafe {
                            units(input.ptr, input.len as usize)
                        }?);
                        s.dom.tree.dataset_set(node, &key, &val)
                    }
                    _ => return None,
                };
                *out = match res {
                    Ok(()) => Output::default(),
                    Err(err) => s.output(Value::Throw(err))?,
                };
                s.finish_links(out)?;
                return Some(());
            }
            let name = String::from_utf16_lossy(name);
            let value = match input.tag {
                tag::NULL => String::new(), // LegacyNullToEmptyString
                tag::TEXT => {
                    String::from_utf16_lossy(unsafe { units(input.ptr, input.len as usize) }?)
                }
                _ => return None,
            };
            s.dom.graph.links.clear();
            *out = s.style_named(handle, &name, Some(&value))?;
            s.finish_links(out)
        })
        .is_some()
}

#[unsafe(no_mangle)]
extern "C" fn bindings_keys(s: &mut Session, handle: u64, names: bool, out: &mut Output) -> bool {
    Reporter::for_session(s)
        .optional("property", || {
            if revoked(s, handle, out)? {
                return Some(());
            }
            if s.navigator.is_list(handle) {
                *out = s.plugin_keys(handle, names)?;
                return Some(());
            }
            let state = &mut s.dom;
            if let Some(area) = s.objects.get(&handle).and_then(Storage::area) {
                *out = if names {
                    crate::bridge::service::string_list(
                        &mut state.output,
                        area.keys().map(|k| k.iter().copied()),
                    )?
                } else {
                    Output {
                        kind: Kind::Number,
                        number: 0.,
                        ..Default::default()
                    }
                };
                return Some(());
            }
            if let Some(&elem) = state.graph.named_maps.get(&handle) {
                *out = if names {
                    let keys = state.tree.attribute_names(elem);
                    crate::bridge::service::string_list(
                        &mut state.output,
                        keys.iter().map(|s| s.encode_utf16()),
                    )?
                } else {
                    Output {
                        kind: Kind::Number,
                        number: state.tree.attr_count(elem) as f64,
                        ..Default::default()
                    }
                };
                return Some(());
            }
            if let Some(files) = state.graph.file_lists.get(&handle) {
                if names {
                    return None;
                }
                *out = Output {
                    kind: Kind::Number,
                    number: files.len() as f64,
                    ..Default::default()
                };
                return Some(());
            }
            if let Some(&node) = state.graph.class_lists.get(&handle) {
                if names {
                    return None;
                }
                *out = Output {
                    kind: Kind::Number,
                    number: state.tree.class_tokens(node).len() as f64,
                    ..Default::default()
                };
                return Some(());
            }
            if let Some(&node) = state.graph.datasets.get(&handle) {
                *out = if names {
                    let keys = state.tree.dataset_keys(node);
                    crate::bridge::service::string_list(
                        &mut state.output,
                        keys.iter().map(|s| s.encode_utf16()),
                    )?
                } else {
                    Output {
                        kind: Kind::Number,
                        number: 0.,
                        ..Default::default()
                    }
                };
                return Some(());
            }
            if let Some(&node) = state.graph.nodes.get(&handle) {
                if state.tree.is_html_tag(node, "form") {
                    if names {
                        return None;
                    }
                    *out = Output {
                        kind: Kind::Number,
                        number: state.tree.form_controls_len(node) as f64,
                        ..Default::default()
                    };
                    return Some(());
                }
                if state.tree.is_html_tag(node, "select") {
                    if names {
                        return None;
                    }
                    *out = Output {
                        kind: Kind::Number,
                        number: state.tree.select_options_len(node) as f64,
                        ..Default::default()
                    };
                    return Some(());
                }
                return None;
            }
            let Some(list) = state.graph.collections.get_mut(&handle) else {
                *out = s.style_keys(handle, names)?;
                return Some(());
            };
            *out = if names {
                crate::bridge::service::string_list(
                    &mut state.output,
                    list.names(&state.tree).iter().map(|s| s.encode_utf16()),
                )?
            } else {
                Output {
                    kind: Kind::Number,
                    number: list.members(&state.tree).len() as f64,
                    ..Default::default()
                }
            };
            Some(())
        })
        .is_some()
}
