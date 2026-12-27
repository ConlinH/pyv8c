//! Cross-origin property descriptors. Archive data cannot grant access to an
//! unrelated slot, even if its generated access-check flag is cleared.
use super::*;

pub(super) const UNDETECTABLE: u8 = 1;
pub(super) const CHECK_ACCESS: u8 = 2;

#[derive(Default)]
#[repr(u8)]
pub(crate) enum Access {
    #[default]
    Ordinary,
    SameOrigin,
    CrossOrigin,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct PropertyView {
    pub name: u32,
    pub symbol: u32,
    pub getter: u32,
    pub setter: u32,
    pub method: u32,
    pub length: u32,
    pub target: u32,
    pub flags: u32,
}
const _: () = assert!(size_of::<PropertyView>() == 32);
impl PropertyView {
    const EMPTY: Self = Self {
        name: ABSENT,
        symbol: 0,
        getter: ABSENT,
        setter: ABSENT,
        method: ABSENT,
        length: 0,
        target: 0,
        flags: 3, // read-only, non-enumerable, configurable
    };

    pub(crate) fn child(target: u32, indexed: bool) -> Self {
        Self {
            target,
            flags: if indexed { 1 } else { 3 },
            ..Self::EMPTY
        }
    }
}

impl Builder<'_> {
    pub(super) fn link_access(
        &mut self,
        definition: &Definition,
        item: &mut Interface,
    ) -> Result<()> {
        let (attributes, operations): (&[&str], &[&str]) = match definition.name.as_str() {
            "Window" => (
                &[
                    "window", "self", "location", "closed", "frames", "length", "top", "opener",
                    "parent",
                ],
                &["blur", "close", "focus", "postMessage"],
            ),
            "Location" => (&["href"], &["replace"]),
            _ => return Ok(()),
        };
        ensure!(
            ["named", "indexed"].iter().all(|kind| definition
                .handlers
                .iter()
                .any(|h| h.kind == *kind && h.access_check && h.site == Site::Instance)),
            "missing access check"
        );
        item.instance_flags |= CHECK_ACCESS;
        let then = self.offset("then")?;
        let plan = &mut self.plan;
        let members = &plan.members[item.first as usize..];
        for member in members {
            for index in [member.slot, member.setter] {
                if index != ABSENT {
                    plan.slots[index as usize].access = Access::SameOrigin;
                }
            }
        }
        let mut rows = Vec::new();
        for &key in attributes.iter().chain(operations) {
            let Some(member) = members
                .iter()
                .find(|m| m.site == Site::Instance as u32 && plan.name(m.name) == key)
            else {
                continue;
            };
            let property = definition
                .properties
                .iter()
                .find(|p| p.site == Site::Instance && p.key.reflected() == key)
                .context("missing cross-origin property")?;
            let access = property.access.as_ref().context("missing access flags")?;
            let mut row = PropertyView {
                name: member.name,
                ..PropertyView::EMPTY
            };
            // The generated flag means "perform a same-origin check".
            if operations.contains(&key) {
                ensure!(
                    property.install == Install::Method && !access.cross_origin,
                    "invalid cross-origin operation"
                );
                row.method = member.slot;
                row.length = member.length;
            } else {
                let read = key != "href";
                let write = matches!(key, "location" | "href");
                ensure!(
                    property.install == Install::Accessor
                        && read != access.cross_origin
                        && write == (access.setter_cross_origin == Some(false))
                        && (!write || member.setter != ABSENT),
                    "invalid cross-origin accessor {key}"
                );
                if read {
                    row.getter = member.slot;
                }
                if write {
                    row.setter = member.setter;
                    row.flags = 2;
                }
            }
            for slot in [row.getter, row.setter, row.method] {
                if slot != ABSENT {
                    plan.slots[slot as usize].access = Access::CrossOrigin;
                }
            }
            rows.push(row);
        }
        rows.push(PropertyView {
            name: then,
            ..PropertyView::EMPTY
        });
        for symbol in 1..=3 {
            rows.push(PropertyView {
                symbol,
                ..PropertyView::EMPTY
            });
        }
        plan.remote.insert(plan.interfaces.len().try_into()?, rows);
        Ok(())
    }
}

#[unsafe(no_mangle)]
extern "C" fn bindings_remote_keys(
    s: &crate::runtime::session::Session,
    brand: u32,
    count: &mut usize,
) -> *const PropertyView {
    let Some(rows) = s.plan.remote.get(&brand) else {
        *count = 0;
        return std::ptr::null();
    };
    *count = rows.len();
    rows.as_ptr()
}
