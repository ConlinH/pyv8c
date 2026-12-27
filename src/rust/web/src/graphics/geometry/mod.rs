pub mod matrix;
pub mod point;
pub mod quad;
pub mod rect;

pub(crate) fn register(entries: &mut Vec<crate::object::Capability>) {
    rect::register(entries);
    point::register(entries);
}
