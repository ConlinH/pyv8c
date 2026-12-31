use super::*;
use crate::runtime::objects::Cleanup;
pub(super) fn invoke(
    session: &mut Session,
    owner: &str,
    key: &str,
    action: Action,
    args: &Args,
    text: &[u16],
    values: &[u64],
) -> Option<Output> {
    let receiver = args.receiver;
    let flag = |bit: u32| args.bits & (1 << bit) != 0;
    if key == "constructor" {
        let time_stamp = u32::try_from(args.argument)
            .ok()
            .and_then(|realm| session.timelines.get(&realm))
            .and_then(|t| t.clock.read("now"))
            .unwrap_or(0.0);
        let mut object = if owner == "EventTarget" {
            pyv8c_web::runtime::events::target()
        } else if owner == "MessageEvent" {
            let [last_id_span, origin_span, source_handle, _user_activation] = values else {
                return None;
            };
            let source = *source_handle;
            let valid_source = source == 0
                || session
                    .timelines
                    .values()
                    .any(|t| t.window.is_some_and(|(w, _)| w == source))
                || crate::api::messaging::valid_port(session, source);
            if !valid_source {
                return None;
            }
            let slice_from = |span: u64| -> Option<&[u16]> {
                let off = (span >> 32) as usize;
                let len = (span & 0xffff_ffff) as usize;
                text.get(off..off.checked_add(len)?)
            };
            let last_event_id = slice_from(*last_id_span)?.to_vec();
            let origin = slice_from(*origin_span)?.to_vec();
            let event_type = text.get(..(*last_id_span >> 32) as usize)?;
            let mut obj = pyv8c_web::runtime::events::message_event(event_type);
            if let Some(ev) = pyv8c_web::runtime::events::state_mut(&mut obj) {
                ev.bubbles = flag(0);
                ev.cancelable = flag(1);
                ev.composed = flag(2);
                ev.time_stamp = time_stamp;
            }
            let id = session.insert_owned(Cleanup::Message, obj);
            session.messages.event_meta.insert(
                id,
                crate::api::messaging::EventMeta {
                    origin,
                    last_event_id,
                    source,
                },
            );
            return Some(Output::new(Kind::Bind, id));
        } else if owner == "ErrorEvent" {
            let [colno_bits, file_span, lineno_bits, msg_span] = values else {
                return None;
            };
            let slice_from = |span: u64| -> Option<&[u16]> {
                let off = (span >> 32) as usize;
                let len = (span & 0xffff_ffff) as usize;
                text.get(off..off.checked_add(len)?)
            };
            let filename = slice_from(*file_span)?.to_vec();
            let message = slice_from(*msg_span)?.to_vec();
            let file_off = (*file_span >> 32) as usize;
            let event_type = text.get(..file_off)?;
            let to_u32 =
                |bits: u64| f64::from_bits(bits).trunc().rem_euclid(4_294_967_296.0) as u32;
            pyv8c_web::runtime::events::error_event(
                event_type,
                flag(0),
                flag(1),
                flag(2),
                time_stamp,
                pyv8c_web::runtime::events::ErrorInfo {
                    message,
                    filename,
                    lineno: to_u32(*lineno_bits),
                    colno: to_u32(*colno_bits),
                },
            )
        } else if owner == "FormDataEvent" {
            let mut obj = pyv8c_web::runtime::events::event_with_interface(
                "FormDataEvent",
                Some("Event"),
                text,
                flag(0),
                flag(1),
                flag(2),
            );
            pyv8c_web::runtime::events::set_time_stamp(&mut obj, time_stamp);
            obj
        } else if owner == "SubmitEvent" {
            let mut obj = pyv8c_web::runtime::events::event_with_interface(
                "SubmitEvent",
                Some("Event"),
                text,
                flag(0),
                flag(1),
                flag(2),
            );
            pyv8c_web::runtime::events::set_time_stamp(&mut obj, time_stamp);
            if let Some(ev) = pyv8c_web::runtime::events::state_mut(&mut obj) {
                ev.submitter = values.first().copied().unwrap_or(0);
            }
            obj
        } else if owner == "PopStateEvent" {
            pyv8c_web::runtime::events::pop_state_event(
                text,
                flag(0),
                flag(1),
                flag(2),
                time_stamp,
                flag(3),
            )
        } else if owner == "HashChangeEvent" {
            let [new_url_span, old_url_span] = values else {
                return None;
            };
            let slice_from = |span: u64| -> Option<&[u16]> {
                let off = (span >> 32) as usize;
                let len = (span & 0xffff_ffff) as usize;
                text.get(off..off.checked_add(len)?)
            };
            let new_url = slice_from(*new_url_span)?.to_vec();
            let old_url = slice_from(*old_url_span)?.to_vec();
            let event_type = text.get(..(*new_url_span >> 32) as usize)?;
            pyv8c_web::runtime::events::hash_change_event(
                event_type,
                flag(0),
                flag(1),
                flag(2),
                time_stamp,
                old_url,
                new_url,
            )
        } else if owner == "CloseEvent" {
            let [code_bits, reason_span] = values else {
                return None;
            };
            let slice_from = |span: u64| -> Option<&[u16]> {
                let off = (span >> 32) as usize;
                let len = (span & 0xffff_ffff) as usize;
                text.get(off..off.checked_add(len)?)
            };
            let reason = slice_from(*reason_span)?.to_vec();
            let event_type = text.get(..(*reason_span >> 32) as usize)?;
            let code = pyv8c_web::network::websocket::to_u16(f64::from_bits(*code_bits));
            let mut obj = pyv8c_web::runtime::events::close_event(
                event_type,
                flag(0),
                flag(1),
                flag(2),
                pyv8c_web::runtime::events::CloseInfo {
                    was_clean: flag(5),
                    code,
                    reason,
                },
            );
            pyv8c_web::runtime::events::set_time_stamp(&mut obj, time_stamp);
            obj
        } else if owner == "UIEvent" {
            let [detail_bits, view_handle] = values else {
                return None;
            };
            let to_i32 = |bits: u64| {
                let n = f64::from_bits(bits);
                if n.is_finite() {
                    n.trunc().rem_euclid(4_294_967_296.0) as u32 as i32
                } else {
                    0
                }
            };
            let mut obj = pyv8c_web::runtime::events::ui_event(
                text,
                flag(0),
                flag(1),
                flag(2),
                pyv8c_web::runtime::events::UiInfo {
                    view: *view_handle,
                    detail: to_i32(*detail_bits),
                    which: 0,
                },
            );
            pyv8c_web::runtime::events::set_time_stamp(&mut obj, time_stamp);
            obj
        } else if owner == "FocusEvent" {
            let [detail_bits, view_handle, related_target] = values else {
                return None;
            };
            let to_i32 = |bits: u64| {
                let n = f64::from_bits(bits);
                if n.is_finite() {
                    n.trunc().rem_euclid(4_294_967_296.0) as u32 as i32
                } else {
                    0
                }
            };
            let mut obj = pyv8c_web::runtime::events::focus_event(
                text,
                flag(0),
                flag(1),
                flag(2),
                pyv8c_web::runtime::events::UiInfo {
                    view: *view_handle,
                    detail: to_i32(*detail_bits),
                    which: 0,
                },
                *related_target,
            );
            pyv8c_web::runtime::events::set_time_stamp(&mut obj, time_stamp);
            obj
        } else if owner == "MouseEvent" {
            let [
                detail_bits,
                view_handle,
                button_bits,
                buttons_bits,
                client_x_bits,
                client_y_bits,
                movement_x_bits,
                movement_y_bits,
                related_target,
                screen_x_bits,
                screen_y_bits,
            ] = values
            else {
                return None;
            };
            let to_i32 = |bits: u64| {
                let n = f64::from_bits(bits);
                if n.is_finite() {
                    n.trunc().rem_euclid(4_294_967_296.0) as u32 as i32
                } else {
                    0
                }
            };
            let to_i16 = |bits: u64| {
                let n = f64::from_bits(bits);
                if n.is_finite() {
                    n.trunc().rem_euclid(65_536.0) as u16 as i16
                } else {
                    0
                }
            };
            let to_u16 = |bits: u64| {
                let n = f64::from_bits(bits);
                if n.is_finite() {
                    n.trunc().rem_euclid(65_536.0) as u16
                } else {
                    0
                }
            };
            let client_x = f64::from_bits(*client_x_bits);
            let client_y = f64::from_bits(*client_y_bits);
            let button = to_i16(*button_bits);
            let which = if button >= 0 {
                (i32::from(button) + 1) as u32
            } else {
                0
            };
            let modifiers = |base_bit: u32| pyv8c_web::runtime::events::ModifierState {
                alt_key: flag(base_bit),
                ctrl_key: flag(base_bit + 1),
                meta_key: flag(base_bit + 2),
                alt_graph: flag(base_bit + 3),
                caps_lock: flag(base_bit + 4),
                fn_key: flag(base_bit + 5),
                num_lock: flag(base_bit + 6),
                scroll_lock: flag(base_bit + 7),
                symbol: flag(base_bit + 8),
                shift_key: flag(base_bit + 9),
            };
            let mut obj = pyv8c_web::runtime::events::mouse_event(
                text,
                flag(0),
                flag(1),
                flag(2),
                pyv8c_web::runtime::events::UiInfo {
                    view: *view_handle,
                    detail: to_i32(*detail_bits),
                    which,
                },
                pyv8c_web::runtime::events::MouseInfo {
                    client_x,
                    client_y,
                    screen_x: f64::from_bits(*screen_x_bits),
                    screen_y: f64::from_bits(*screen_y_bits),
                    page_x: client_x,
                    page_y: client_y,
                    offset_x: client_x,
                    offset_y: client_y,
                    movement_x: to_i32(*movement_x_bits),
                    movement_y: to_i32(*movement_y_bits),
                    button,
                    buttons: to_u16(*buttons_bits),
                    modifiers: modifiers(5),
                },
                *related_target,
            );
            pyv8c_web::runtime::events::set_time_stamp(&mut obj, time_stamp);
            obj
        } else if owner == "PointerEvent" {
            let [
                detail_bits,
                view_handle,
                button_bits,
                buttons_bits,
                client_x_bits,
                client_y_bits,
                movement_x_bits,
                movement_y_bits,
                related_target,
                screen_x_bits,
                screen_y_bits,
                height_bits,
                pointer_id_bits,
                pointer_type_span,
                pressure_bits,
                tangential_pressure_bits,
                tilt_x_bits,
                tilt_y_bits,
                twist_bits,
                width_bits,
            ] = values
            else {
                return None;
            };
            let to_i32 = |bits: u64| {
                let n = f64::from_bits(bits);
                if n.is_finite() {
                    n.trunc().rem_euclid(4_294_967_296.0) as u32 as i32
                } else {
                    0
                }
            };
            let to_i16 = |bits: u64| {
                let n = f64::from_bits(bits);
                if n.is_finite() {
                    n.trunc().rem_euclid(65_536.0) as u16 as i16
                } else {
                    0
                }
            };
            let to_u16 = |bits: u64| {
                let n = f64::from_bits(bits);
                if n.is_finite() {
                    n.trunc().rem_euclid(65_536.0) as u16
                } else {
                    0
                }
            };
            let ptype_off = (*pointer_type_span >> 32) as usize;
            let ptype_len = (*pointer_type_span & 0xffff_ffff) as usize;
            let event_type = text.get(..ptype_off)?;
            let pointer_type =
                String::from_utf16_lossy(text.get(ptype_off..ptype_off.checked_add(ptype_len)?)?);
            let client_x = f64::from_bits(*client_x_bits);
            let client_y = f64::from_bits(*client_y_bits);
            let button = to_i16(*button_bits);
            let which = if button >= 0 {
                (i32::from(button) + 1) as u32
            } else {
                0
            };
            let modifiers = |base_bit: u32| pyv8c_web::runtime::events::ModifierState {
                alt_key: flag(base_bit),
                ctrl_key: flag(base_bit + 1),
                meta_key: flag(base_bit + 2),
                alt_graph: flag(base_bit + 3),
                caps_lock: flag(base_bit + 4),
                fn_key: flag(base_bit + 5),
                num_lock: flag(base_bit + 6),
                scroll_lock: flag(base_bit + 7),
                symbol: flag(base_bit + 8),
                shift_key: flag(base_bit + 9),
            };
            let mut obj = pyv8c_web::runtime::events::pointer_event(
                event_type,
                flag(0),
                flag(1),
                flag(2),
                pyv8c_web::runtime::events::UiInfo {
                    view: *view_handle,
                    detail: to_i32(*detail_bits),
                    which,
                },
                pyv8c_web::runtime::events::MouseInfo {
                    client_x,
                    client_y,
                    screen_x: f64::from_bits(*screen_x_bits),
                    screen_y: f64::from_bits(*screen_y_bits),
                    page_x: client_x,
                    page_y: client_y,
                    offset_x: client_x,
                    offset_y: client_y,
                    movement_x: to_i32(*movement_x_bits),
                    movement_y: to_i32(*movement_y_bits),
                    button,
                    buttons: to_u16(*buttons_bits),
                    modifiers: modifiers(5),
                },
                pyv8c_web::runtime::events::PointerInfo {
                    pointer_id: to_i32(*pointer_id_bits),
                    width: f64::from_bits(*width_bits),
                    height: f64::from_bits(*height_bits),
                    pressure: f64::from_bits(*pressure_bits) as f32,
                    tangential_pressure: f64::from_bits(*tangential_pressure_bits) as f32,
                    tilt_x: to_i32(*tilt_x_bits),
                    tilt_y: to_i32(*tilt_y_bits),
                    twist: to_i32(*twist_bits),
                    pointer_type,
                    is_primary: flag(25),
                },
                *related_target,
            );
            pyv8c_web::runtime::events::set_time_stamp(&mut obj, time_stamp);
            obj
        } else if owner == "KeyboardEvent" {
            let [
                detail_bits,
                view_handle,
                char_code_bits,
                code_span,
                key_span,
                key_code_bits,
                location_bits,
            ] = values
            else {
                return None;
            };
            let to_i32 = |bits: u64| {
                let n = f64::from_bits(bits);
                if n.is_finite() {
                    n.trunc().rem_euclid(4_294_967_296.0) as u32 as i32
                } else {
                    0
                }
            };
            let to_u32 = |bits: u64| {
                let n = f64::from_bits(bits);
                if n.is_finite() {
                    n.trunc().rem_euclid(4_294_967_296.0) as u32
                } else {
                    0
                }
            };
            let slice_from = |span: u64| -> Option<&[u16]> {
                let off = (span >> 32) as usize;
                let len = (span & 0xffff_ffff) as usize;
                text.get(off..off.checked_add(len)?)
            };
            let event_type = text.get(..(*code_span >> 32) as usize)?;
            let code = slice_from(*code_span)?.to_vec();
            let key_text = slice_from(*key_span)?.to_vec();
            let key_code_u32 = to_u32(*key_code_bits);
            let char_code_u32 = to_u32(*char_code_bits);
            let modifiers = pyv8c_web::runtime::events::ModifierState {
                alt_key: flag(5),
                ctrl_key: flag(6),
                meta_key: flag(7),
                alt_graph: flag(8),
                caps_lock: flag(9),
                fn_key: flag(10),
                num_lock: flag(11),
                scroll_lock: flag(12),
                symbol: flag(13),
                shift_key: flag(14),
            };
            let mut obj = pyv8c_web::runtime::events::keyboard_event(
                event_type,
                flag(0),
                flag(1),
                flag(2),
                pyv8c_web::runtime::events::UiInfo {
                    view: *view_handle,
                    detail: to_i32(*detail_bits),
                    which: key_code_u32,
                },
                pyv8c_web::runtime::events::KeyboardInfo {
                    key: key_text,
                    code,
                    location: to_u32(*location_bits),
                    repeat: flag(21),
                    is_composing: flag(17),
                    char_code: char_code_u32 as i32,
                    key_code: key_code_u32 as i32,
                    modifiers,
                },
            );
            pyv8c_web::runtime::events::set_time_stamp(&mut obj, time_stamp);
            obj
        } else if owner == "WheelEvent" {
            let [
                detail_bits,
                view_handle,
                button_bits,
                buttons_bits,
                client_x_bits,
                client_y_bits,
                movement_x_bits,
                movement_y_bits,
                related_target,
                screen_x_bits,
                screen_y_bits,
                delta_mode_bits,
                delta_x_bits,
                delta_y_bits,
                delta_z_bits,
                wheel_delta_x_bits,
                wheel_delta_y_bits,
            ] = values
            else {
                return None;
            };
            let to_i32 = |bits: u64| {
                let n = f64::from_bits(bits);
                if n.is_finite() {
                    n.trunc().rem_euclid(4_294_967_296.0) as u32 as i32
                } else {
                    0
                }
            };
            let to_u32 = |bits: u64| {
                let n = f64::from_bits(bits);
                if n.is_finite() {
                    n.trunc().rem_euclid(4_294_967_296.0) as u32
                } else {
                    0
                }
            };
            let to_i16 = |bits: u64| {
                let n = f64::from_bits(bits);
                if n.is_finite() {
                    n.trunc().rem_euclid(65_536.0) as u16 as i16
                } else {
                    0
                }
            };
            let to_u16 = |bits: u64| {
                let n = f64::from_bits(bits);
                if n.is_finite() {
                    n.trunc().rem_euclid(65_536.0) as u16
                } else {
                    0
                }
            };
            let client_x = f64::from_bits(*client_x_bits);
            let client_y = f64::from_bits(*client_y_bits);
            let delta_x = f64::from_bits(*delta_x_bits);
            let delta_y = f64::from_bits(*delta_y_bits);
            let raw_wdx = to_i32(*wheel_delta_x_bits);
            let raw_wdy = to_i32(*wheel_delta_y_bits);
            let wheel_delta_x = if raw_wdx != 0 {
                raw_wdx
            } else {
                delta_x.trunc() as i32
            };
            let wheel_delta_y = if raw_wdy != 0 {
                raw_wdy
            } else {
                delta_y.trunc() as i32
            };
            let button = to_i16(*button_bits);
            let which = if button >= 0 {
                (i32::from(button) + 1) as u32
            } else {
                0
            };
            let modifiers = pyv8c_web::runtime::events::ModifierState {
                alt_key: flag(5),
                ctrl_key: flag(6),
                meta_key: flag(7),
                alt_graph: flag(8),
                caps_lock: flag(9),
                fn_key: flag(10),
                num_lock: flag(11),
                scroll_lock: flag(12),
                symbol: flag(13),
                shift_key: flag(14),
            };
            let mut obj = pyv8c_web::runtime::events::wheel_event(
                text,
                flag(0),
                flag(1),
                flag(2),
                pyv8c_web::runtime::events::UiInfo {
                    view: *view_handle,
                    detail: to_i32(*detail_bits),
                    which,
                },
                pyv8c_web::runtime::events::MouseInfo {
                    client_x,
                    client_y,
                    screen_x: f64::from_bits(*screen_x_bits),
                    screen_y: f64::from_bits(*screen_y_bits),
                    page_x: client_x,
                    page_y: client_y,
                    offset_x: client_x,
                    offset_y: client_y,
                    movement_x: to_i32(*movement_x_bits),
                    movement_y: to_i32(*movement_y_bits),
                    button,
                    buttons: to_u16(*buttons_bits),
                    modifiers,
                },
                pyv8c_web::runtime::events::WheelInfo {
                    delta_x,
                    delta_y,
                    delta_z: f64::from_bits(*delta_z_bits),
                    delta_mode: to_u32(*delta_mode_bits),
                    wheel_delta_x,
                    wheel_delta_y,
                    momentum: flag(28),
                },
                *related_target,
            );
            pyv8c_web::runtime::events::set_time_stamp(&mut obj, time_stamp);
            obj
        } else if owner == "InputEvent" {
            let [
                detail_bits,
                view_handle,
                data_span,
                data_transfer,
                input_type_span,
            ] = values
            else {
                return None;
            };
            let to_i32 = |bits: u64| {
                let n = f64::from_bits(bits);
                if n.is_finite() {
                    n.trunc().rem_euclid(4_294_967_296.0) as u32 as i32
                } else {
                    0
                }
            };
            let type_end = if *data_span != u64::MAX {
                (*data_span >> 32) as usize
            } else {
                (*input_type_span >> 32) as usize
            };
            let event_type = text.get(..type_end)?;
            let data = if *data_span == u64::MAX {
                None
            } else {
                let off = (*data_span >> 32) as usize;
                let len = (*data_span & 0xffff_ffff) as usize;
                Some(text.get(off..off.checked_add(len)?)?.to_vec())
            };
            let it_off = (*input_type_span >> 32) as usize;
            let it_len = (*input_type_span & 0xffff_ffff) as usize;
            let input_type = text.get(it_off..it_off.checked_add(it_len)?)?.to_vec();
            let mut obj = pyv8c_web::runtime::events::input_event(
                event_type,
                flag(0),
                flag(1),
                flag(2),
                pyv8c_web::runtime::events::UiInfo {
                    view: *view_handle,
                    detail: to_i32(*detail_bits),
                    which: 0,
                },
                pyv8c_web::runtime::events::InputInfo {
                    data,
                    input_type,
                    is_composing: flag(8),
                    data_transfer: *data_transfer,
                },
            );
            pyv8c_web::runtime::events::set_time_stamp(&mut obj, time_stamp);
            obj
        } else if owner == "MediaQueryListEvent" {
            let [media_span] = values else {
                return None;
            };
            let off = (*media_span >> 32) as usize;
            let len = (*media_span & 0xffff_ffff) as usize;
            let media = text.get(off..off.checked_add(len)?)?.to_vec();
            let event_type = text.get(..off)?;
            pyv8c_web::runtime::events::media_query_list_event(
                event_type,
                flag(0),
                flag(1),
                flag(2),
                time_stamp,
                media,
                flag(3),
            )
        } else if owner == "PromiseRejectionEvent" {
            pyv8c_web::runtime::events::promise_rejection_event(
                text,
                flag(0),
                flag(1),
                flag(2),
                time_stamp,
            )
        } else {
            let mut obj = pyv8c_web::runtime::events::event(
                text,
                flag(0),
                flag(1),
                flag(2),
                owner == "CustomEvent",
            );
            pyv8c_web::runtime::events::set_time_stamp(&mut obj, time_stamp);
            obj
        };
        if owner == "ProgressEvent" {
            let [loaded, total] = values else { return None };
            let loaded = f64::from_bits(*loaded);
            let total = f64::from_bits(*total);
            if !loaded.is_finite() || !total.is_finite() {
                return None;
            }
            object = pyv8c_web::runtime::events::progress(
                object,
                pyv8c_web::runtime::events::Progress {
                    computable: flag(3),
                    loaded,
                    total,
                },
            );
        }
        return Some(Output::new(Kind::Bind, session.insert(object)));
    }
    if owner == "MessageEvent"
        && action == Action::Get
        && key != "isTrusted"
        && let Some(meta) = session.messages.event_meta.get(&receiver)
    {
        return Some(match key {
            "data" => Output::new(Kind::DetailSlot, 0),
            "ports" => Output::new(Kind::DetailSlot, 1),
            "origin" => Output::slice(Kind::Text, &meta.origin),
            "lastEventId" => Output::slice(Kind::Text, &meta.last_event_id),
            "source" => Output::new(Kind::Reference, meta.source),
            _ => return None,
        });
    }
    if owner == "MessageEvent" && key == "initMessageEvent" {
        let [type_span, origin_span, last_id_span, source_handle] = values else {
            return None;
        };
        let source = *source_handle;
        let valid_source = source == 0
            || session
                .timelines
                .values()
                .any(|t| t.window.is_some_and(|(w, _)| w == source))
            || crate::api::messaging::valid_port(session, source);
        if !valid_source {
            return None;
        }
        let slice_from = |span: u64| -> Option<&[u16]> {
            let off = (span >> 32) as usize;
            let len = (span & 0xffff_ffff) as usize;
            text.get(off..off.checked_add(len)?)
        };
        let event_type = slice_from(*type_span)?;
        let origin = slice_from(*origin_span)?.to_vec();
        let last_event_id = slice_from(*last_id_span)?.to_vec();
        let event = session.objects.get_mut(&receiver)?;
        if !pyv8c_web::runtime::events::init_event(event, event_type, flag(1), flag(2)) {
            return Some(Output::default());
        }
        session.objects.track(receiver, Cleanup::Message);
        session.messages.event_meta.insert(
            receiver,
            crate::api::messaging::EventMeta {
                origin,
                last_event_id,
                source,
            },
        );
        return Some(Output::new(Kind::StoreDetail, 0));
    }
    if owner == "KeyboardEvent" && key == "initKeyboardEvent" {
        let [type_span, view_handle, _key_id_span, location_bits] = values else {
            return None;
        };
        let off = (*type_span >> 32) as usize;
        let len = (*type_span & 0xffff_ffff) as usize;
        let event_type = text.get(off..off.checked_add(len)?)?;
        let loc_n = f64::from_bits(*location_bits);
        let location = if loc_n.is_finite() {
            loc_n.trunc().rem_euclid(4_294_967_296.0) as u32
        } else {
            0
        };
        let event = session.objects.get_mut(&receiver)?;
        let _ = pyv8c_web::runtime::events::init_keyboard_event(
            event,
            event_type,
            flag(1),
            flag(2),
            *view_handle,
            location,
            flag(6),
            flag(7),
            flag(8),
            flag(9),
        );
        return Some(Output::default());
    }
    if key == "pointerType" {
        let s = session
            .objects
            .get(&receiver)
            .and_then(pyv8c_web::runtime::events::state)?
            .pointer
            .as_ref()?
            .pointer_type
            .clone();
        session.effects.text_buf.clear();
        session.effects.text_buf.extend(s.encode_utf16());
        return Some(Output::slice(Kind::Text, &session.effects.text_buf));
    }
    let event = session.objects.get_mut(&receiver)?;
    if matches!(key, "initEvent" | "initCustomEvent") {
        let updated = pyv8c_web::runtime::events::init_event(event, text, flag(1), flag(2));
        return Some(if updated && key == "initCustomEvent" {
            Output::new(Kind::StoreDetail, 0)
        } else {
            Output::default()
        });
    }
    if action == Action::Set {
        match key {
            "cancelBubble" if flag(0) => pyv8c_web::runtime::events::stop(event, false),
            "returnValue" if !flag(0) => pyv8c_web::runtime::events::prevent_default(event),
            "cancelBubble" | "returnValue" => {}
            _ => return None,
        }
        return Some(Output::default());
    }
    let state = pyv8c_web::runtime::events::state(event)?;
    Some(match key {
        "detail" => {
            if let Some(ui) = state.ui.as_ref() {
                Output::new(Kind::Number, f64::from(ui.detail).to_bits())
            } else {
                Output::new(Kind::Detail, 0)
            }
        }
        "error" | "formData" | "state" => Output::new(Kind::Detail, 0),
        "hasUAVisualTransition" => {
            Output::boolean(state.pop_state.as_ref()?.has_ua_visual_transition)
        }
        "oldURL" => Output::slice(Kind::Text, &state.hash_change.as_ref()?.old_url),
        "newURL" => Output::slice(Kind::Text, &state.hash_change.as_ref()?.new_url),
        "view" => Output::new(Kind::Reference, state.ui.as_ref()?.view),
        "which" => Output::new(Kind::Integer, state.ui.as_ref()?.which.into()),
        "relatedTarget" => Output::new(Kind::Reference, state.related_target),
        "clientX" | "x" => Output::new(Kind::Number, state.mouse.as_ref()?.client_x.to_bits()),
        "clientY" | "y" => Output::new(Kind::Number, state.mouse.as_ref()?.client_y.to_bits()),
        "screenX" => Output::new(Kind::Number, state.mouse.as_ref()?.screen_x.to_bits()),
        "screenY" => Output::new(Kind::Number, state.mouse.as_ref()?.screen_y.to_bits()),
        "pageX" => Output::new(Kind::Number, state.mouse.as_ref()?.page_x.to_bits()),
        "pageY" => Output::new(Kind::Number, state.mouse.as_ref()?.page_y.to_bits()),
        "offsetX" => Output::new(Kind::Number, state.mouse.as_ref()?.offset_x.to_bits()),
        "offsetY" => Output::new(Kind::Number, state.mouse.as_ref()?.offset_y.to_bits()),
        "movementX" => Output::new(
            Kind::Number,
            f64::from(state.mouse.as_ref()?.movement_x).to_bits(),
        ),
        "movementY" => Output::new(
            Kind::Number,
            f64::from(state.mouse.as_ref()?.movement_y).to_bits(),
        ),
        "button" => Output::new(
            Kind::Number,
            f64::from(state.mouse.as_ref()?.button).to_bits(),
        ),
        "buttons" => Output::new(Kind::Integer, state.mouse.as_ref()?.buttons.into()),
        "ctrlKey" => Output::boolean(
            state
                .mouse
                .as_ref()
                .map(|m| m.modifiers.ctrl_key)
                .or_else(|| state.keyboard.as_ref().map(|k| k.modifiers.ctrl_key))?,
        ),
        "shiftKey" => Output::boolean(
            state
                .mouse
                .as_ref()
                .map(|m| m.modifiers.shift_key)
                .or_else(|| state.keyboard.as_ref().map(|k| k.modifiers.shift_key))?,
        ),
        "altKey" => Output::boolean(
            state
                .mouse
                .as_ref()
                .map(|m| m.modifiers.alt_key)
                .or_else(|| state.keyboard.as_ref().map(|k| k.modifiers.alt_key))?,
        ),
        "metaKey" => Output::boolean(
            state
                .mouse
                .as_ref()
                .map(|m| m.modifiers.meta_key)
                .or_else(|| state.keyboard.as_ref().map(|k| k.modifiers.meta_key))?,
        ),
        "getModifierState" => {
            let key_name = String::from_utf16_lossy(text);
            let active = state
                .mouse
                .as_ref()
                .map(|m| m.modifier_state(&key_name))
                .or_else(|| state.keyboard.as_ref().map(|k| k.modifiers.get(&key_name)))?;
            Output::boolean(active)
        }
        "key" => Output::slice(Kind::Text, &state.keyboard.as_ref()?.key),
        "code" => {
            if let Some(close) = state.close.as_ref() {
                Output::new(Kind::Integer, u64::from(close.code))
            } else {
                Output::slice(Kind::Text, &state.keyboard.as_ref()?.code)
            }
        }
        "location" => Output::new(Kind::Integer, state.keyboard.as_ref()?.location.into()),
        "repeat" => Output::boolean(state.keyboard.as_ref()?.repeat),
        "charCode" => Output::new(
            Kind::Number,
            f64::from(state.keyboard.as_ref()?.char_code).to_bits(),
        ),
        "keyCode" => Output::new(
            Kind::Number,
            f64::from(state.keyboard.as_ref()?.key_code).to_bits(),
        ),
        "isComposing" => Output::boolean(
            state
                .keyboard
                .as_ref()
                .map(|k| k.is_composing)
                .or_else(|| state.input.as_ref().map(|i| i.is_composing))?,
        ),
        "deltaX" => Output::new(Kind::Number, state.wheel.as_ref()?.delta_x.to_bits()),
        "deltaY" => Output::new(Kind::Number, state.wheel.as_ref()?.delta_y.to_bits()),
        "deltaZ" => Output::new(Kind::Number, state.wheel.as_ref()?.delta_z.to_bits()),
        "deltaMode" => Output::new(Kind::Integer, state.wheel.as_ref()?.delta_mode.into()),
        "wheelDelta" => Output::new(
            Kind::Number,
            f64::from(state.wheel.as_ref()?.wheel_delta()).to_bits(),
        ),
        "wheelDeltaX" => Output::new(
            Kind::Number,
            f64::from(state.wheel.as_ref()?.wheel_delta_x).to_bits(),
        ),
        "wheelDeltaY" => Output::new(
            Kind::Number,
            f64::from(state.wheel.as_ref()?.wheel_delta_y).to_bits(),
        ),
        "momentum" => Output::boolean(state.wheel.as_ref()?.momentum),
        "data" => match state.input.as_ref()?.data.as_deref() {
            Some(s) => Output::slice(Kind::Text, s),
            None => Output::new(Kind::Reference, 0),
        },
        "inputType" => Output::slice(Kind::Text, &state.input.as_ref()?.input_type),
        "dataTransfer" => Output::new(Kind::Reference, state.input.as_ref()?.data_transfer),
        "promise" => Output::new(Kind::DetailSlot, 0),
        "reason" => {
            if let Some(close) = state.close.as_ref() {
                Output::slice(Kind::Text, &close.reason)
            } else {
                Output::new(Kind::DetailSlot, 1)
            }
        }
        "wasClean" => Output::boolean(state.close.as_ref()?.was_clean),
        "media" => Output::slice(Kind::Text, &state.media_query.as_ref()?.media),
        "matches" => Output::boolean(state.media_query.as_ref()?.matches),
        "pointerId" => Output::new(
            Kind::Number,
            f64::from(state.pointer.as_ref()?.pointer_id).to_bits(),
        ),
        "width" => Output::new(Kind::Number, state.pointer.as_ref()?.width.to_bits()),
        "height" => Output::new(Kind::Number, state.pointer.as_ref()?.height.to_bits()),
        "pressure" => Output::new(
            Kind::Number,
            f64::from(state.pointer.as_ref()?.pressure).to_bits(),
        ),
        "tangentialPressure" => Output::new(
            Kind::Number,
            f64::from(state.pointer.as_ref()?.tangential_pressure).to_bits(),
        ),
        "tiltX" => Output::new(
            Kind::Number,
            f64::from(state.pointer.as_ref()?.tilt_x).to_bits(),
        ),
        "tiltY" => Output::new(
            Kind::Number,
            f64::from(state.pointer.as_ref()?.tilt_y).to_bits(),
        ),
        "twist" => Output::new(
            Kind::Number,
            f64::from(state.pointer.as_ref()?.twist).to_bits(),
        ),
        "isPrimary" => Output::boolean(state.pointer.as_ref()?.is_primary),
        "submitter" => Output::new(Kind::Reference, state.submitter),
        "message" => Output::slice(Kind::Text, &state.error.as_ref()?.message),
        "filename" => Output::slice(Kind::Text, &state.error.as_ref()?.filename),
        "lineno" => Output::new(Kind::Integer, state.error.as_ref()?.lineno.into()),
        "colno" => Output::new(Kind::Integer, state.error.as_ref()?.colno.into()),
        "timeStamp" => Output::new(Kind::Number, state.time_stamp.to_bits()),
        "lengthComputable" => Output::boolean(state.progress.as_ref()?.computable),
        "loaded" => Output::new(Kind::Number, state.progress.as_ref()?.loaded.to_bits()),
        "total" => Output::new(Kind::Number, state.progress.as_ref()?.total.to_bits()),
        "type" => Output::slice(Kind::Text, &state.kind),
        "target" | "srcElement" => Output::new(Kind::Reference, state.target),
        "currentTarget" => Output::new(Kind::Reference, state.current_target),
        "composedPath" => {
            let path = session
                .effects
                .dispatches
                .get(&receiver)
                .map(Dispatch::composed_path)
                .unwrap_or_default();
            session.effects.composed_path_buf = path;
            Output::new(Kind::Sequence, receiver)
        }
        "eventPhase" => Output::new(Kind::Integer, state.phase.into()),
        "bubbles" => Output::boolean(state.bubbles),
        "cancelable" => Output::boolean(state.cancelable),
        "composed" => Output::boolean(state.composed),
        "isTrusted" => Output::boolean(state.trusted),
        "defaultPrevented" => Output::boolean(state.default_prevented),
        "returnValue" => Output::boolean(!state.default_prevented),
        "cancelBubble" => Output::boolean(state.stopped),
        "preventDefault" => {
            pyv8c_web::runtime::events::prevent_default(event);
            Output::default()
        }
        "stopPropagation" | "stopImmediatePropagation" => {
            pyv8c_web::runtime::events::stop(event, key == "stopImmediatePropagation");
            Output::default()
        }
        _ => return None,
    })
}
