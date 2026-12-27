use super::*;
#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_script_error(
    session: *mut Session,
    realm: u32,
    message: *const u16,
    message_len: usize,
    filename: *const u16,
    filename_len: usize,
    lineno: u32,
    colno: u32,
    brand: *mut u32,
    handle: *mut u64,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(session) = (unsafe { session.as_mut() }) else {
            return false;
        };
        if brand.is_null()
            || handle.is_null()
            || (message_len != 0 && message.is_null())
            || (filename_len != 0 && filename.is_null())
        {
            return false;
        }
        let Some(&class_id) = session.plan.classes.get("ErrorEvent") else {
            return false;
        };
        let time_stamp = session
            .timelines
            .get(&realm)
            .and_then(|t| t.clock.read("now"))
            .unwrap_or(0.0);
        let msg = if message_len == 0 {
            Vec::new()
        } else {
            unsafe { slice::from_raw_parts(message, message_len) }.to_vec()
        };
        let file = if filename_len == 0 {
            Vec::new()
        } else {
            unsafe { slice::from_raw_parts(filename, filename_len) }.to_vec()
        };
        let kind: Vec<u16> = "error".encode_utf16().collect();
        let event = pyv8c_web::runtime::events::error_event(
            &kind,
            false,
            true,
            false,
            time_stamp,
            pyv8c_web::runtime::events::ErrorInfo {
                message: msg,
                filename: file,
                lineno,
                colno,
            },
        );
        let id = session.insert(event);
        unsafe {
            *brand = class_id;
            *handle = id;
        }
        true
    }))
    .unwrap_or(false)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_error_details(
    session: *const Session,
    event: u64,
    message: *mut *const u16,
    message_len: *mut usize,
    filename: *mut *const u16,
    filename_len: *mut usize,
    lineno: *mut u32,
    colno: *mut u32,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(session) = (unsafe { session.as_ref() }) else {
            return false;
        };
        let Some(info) = session
            .objects
            .get(&event)
            .and_then(pyv8c_web::runtime::events::state)
            .and_then(|s| s.error.as_ref())
        else {
            return false;
        };
        unsafe {
            *message = info.message.as_ptr();
            *message_len = info.message.len();
            *filename = info.filename.as_ptr();
            *filename_len = info.filename.len();
            *lineno = info.lineno;
            *colno = info.colno;
        }
        true
    }))
    .unwrap_or(false)
}
