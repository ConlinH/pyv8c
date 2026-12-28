//! Ordered, cycle-safe DFS. Readiness covers fetch and compilation only.
//! V8 owns evaluation, including top-level await and cached exceptions.
use super::*;

pub(super) fn status(records: &mut HashMap<u64, ModuleRecord>, root: u64) -> GraphOutcome {
    if let Some(record) = records.get(&root) {
        match &record.status {
            ModuleStatus::Fetching { .. }
            | ModuleStatus::Fetched { .. }
            | ModuleStatus::Compiling => return GraphOutcome::Pending,
            ModuleStatus::Compiled { deps, ready } if *ready || deps.is_empty() => {
                return GraphOutcome::Ready(root);
            }
            _ => {}
        }
    }
    let mut seen = HashSet::new();
    let mut stack = vec![root];
    let mut pending = false;
    let mut first_error = None;
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        let Some(record) = records.get(&id) else {
            return GraphOutcome::FetchFailed("Missing module record".into());
        };
        match &record.status {
            ModuleStatus::FetchFailed(msg) => return GraphOutcome::FetchFailed(msg.clone()),
            ModuleStatus::Fetching { .. }
            | ModuleStatus::Fetched { .. }
            | ModuleStatus::Compiling => pending = true,
            ModuleStatus::CompileError => {
                first_error.get_or_insert(GraphOutcome::CompileError(id));
            }
            ModuleStatus::ResolveError(msg) => {
                first_error.get_or_insert_with(|| GraphOutcome::ResolveError(msg.clone()));
            }
            ModuleStatus::Compiled { deps, ready } => {
                if !ready {
                    stack.extend(deps.iter().rev().copied());
                }
            }
        }
    }
    if pending {
        return GraphOutcome::Pending;
    }
    if let Some(error) = first_error {
        return error;
    }
    // Edges are immutable once compiled. Never cache a partial walk of a cycle.
    for id in seen {
        if let Some(ModuleStatus::Compiled { ready, .. }) =
            records.get_mut(&id).map(|r| &mut r.status)
        {
            *ready = true;
        }
    }
    GraphOutcome::Ready(root)
}
