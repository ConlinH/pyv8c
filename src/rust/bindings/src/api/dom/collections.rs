//! Iteration returns borrowed spans, consumed before any JS callbacks.
use crate::{reply, runtime::session::Session};
use pyv8c_web::primitives::values::Item;

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub(crate) struct Slice {
    data: *const u8,
    size: usize,
}
impl From<&str> for Slice {
    fn from(text: &str) -> Self {
        Self {
            data: text.as_ptr(),
            size: text.len(),
        }
    }
}
#[repr(C)]
#[derive(Default)]
struct Iteration {
    items: [Slice; 2],
    objects: [crate::bridge::arguments::DataObject; 2],
    count: u32,
}
const _: () = assert!(size_of::<Iteration>() == 72);

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_next(
    session: *mut Session,
    source: u64,
    cursor: u64,
    out: *mut Iteration,
) -> bool {
    reply(out, || {
        if source == cursor {
            return None;
        }
        let session = unsafe { session.as_mut() }?;
        let is_form_data = session
            .objects
            .get(&source)
            .is_some_and(|o| o.supports("FormData"));
        if is_form_data {
            use pyv8c_web::network::http::form_data::{self, FormData, FormStep, FormValue};
            let [src, cur] = session.objects.get_disjoint_mut([&source, &cursor]);
            let step = form_data::next_step(src?, cur?)?;
            let (idx, kind) = match step {
                FormStep::End => return Some(Iteration::default()),
                FormStep::Key(i) => (i, 0u8),
                FormStep::Value(i) => (i, 1u8),
                FormStep::Entry(i) => (i, 2u8),
            };
            // Materialize any File handle before borrowing string slices from session.objects.
            let is_file = matches!(
                session
                    .objects
                    .typed::<FormData>(source)?
                    .entries()
                    .get(idx)?
                    .value,
                FormValue::File { .. }
            );
            let file_obj = if is_file && kind != 0 {
                crate::api::form_data::materialize_file(session, source, idx)?
            } else {
                crate::bridge::arguments::DataObject::default()
            };
            let entry = session
                .objects
                .typed::<FormData>(source)?
                .entries()
                .get(idx)?;
            return Some(match kind {
                0 => Iteration {
                    items: [entry.name.as_str().into(), Slice::default()],
                    count: 1,
                    ..Default::default()
                },
                1 => match &entry.value {
                    FormValue::Text(s) => Iteration {
                        items: [s.as_str().into(), Slice::default()],
                        count: 1,
                        ..Default::default()
                    },
                    FormValue::File { .. } => Iteration {
                        objects: [file_obj, crate::bridge::arguments::DataObject::default()],
                        count: 1,
                        ..Default::default()
                    },
                },
                _ => match &entry.value {
                    FormValue::Text(s) => Iteration {
                        items: [entry.name.as_str().into(), s.as_str().into()],
                        count: 2,
                        ..Default::default()
                    },
                    FormValue::File { .. } => Iteration {
                        items: [entry.name.as_str().into(), Slice::default()],
                        objects: [crate::bridge::arguments::DataObject::default(), file_obj],
                        count: 2,
                    },
                },
            });
        }
        let [source, cursor] = session.objects.get_disjoint_mut([&source, &cursor]);
        let (source, cursor) = (source?, cursor?);
        let item = pyv8c_web::primitives::values::next(source, cursor)
            .or_else(|| pyv8c_web::network::http::next(source, cursor))?;
        Some(match item {
            Item::End => Iteration::default(),
            Item::Single(item) => Iteration {
                items: [item.into(), Slice::default()],
                count: 1,
                ..Default::default()
            },
            Item::Pair(key, value) => Iteration {
                items: [key.into(), value.into()],
                count: 2,
                ..Default::default()
            },
        })
    })
}
