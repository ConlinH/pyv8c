use super::Capability;
use crate::graphics::geometry;

pub fn capabilities() -> Vec<Capability> {
    let mut entries = Vec::new();
    geometry::register(&mut entries);
    entries
}
