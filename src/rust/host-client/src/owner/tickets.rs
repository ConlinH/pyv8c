//! Owner-local operation identities.
use super::{Error, OperationId};
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct TicketRegistry {
    next: u64,
    active: HashSet<OperationId>,
}

impl TicketRegistry {
    pub(super) fn issue(&mut self) -> Result<OperationId, Error> {
        self.next = self.next.checked_add(1).ok_or(Error::Closed)?;
        let id = OperationId(self.next);
        let inserted = self.active.insert(id);
        debug_assert!(inserted);
        Ok(id)
    }
    pub(super) fn forget(&mut self, id: OperationId) {
        self.active.remove(&id);
    }
    pub(super) fn clear(&mut self) {
        self.active.clear();
    }
    #[cfg(test)]
    pub(super) fn contains(&self, id: OperationId) -> bool {
        self.active.contains(&id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn identities_are_monotonic_and_releaseable() {
        let mut registry = TicketRegistry::default();
        let first = registry.issue().unwrap();
        let second = registry.issue().unwrap();
        assert!(first.0 < second.0);
        assert!(registry.contains(first));
        registry.forget(first);
        assert!(!registry.contains(first));
        assert!(registry.contains(second));
        registry.clear();
        assert!(!registry.contains(second));
    }
}
