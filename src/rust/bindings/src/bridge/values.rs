use super::arguments::*;
use std::slice;
#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_data(
    session: *mut Session,
    slot: u32,
    realm: u32,
    receiver: u64,
    args: *const DataArg,
    count: usize,
    out: *mut DataReply,
) -> bool {
    reply(out, || {
        let session = unsafe { session.as_mut() }?;
        let plan = session.plan.clone();
        let index = slot as usize;
        let row = plan.slots.get(index)?;
        if row.kind != crate::linker::DATA
            || count > u32::MAX as usize
            || (count != 0 && args.is_null())
        {
            return None;
        }
        let owner = plan.name(plan.interfaces.get(row.owner as usize)?.name);
        let key = plan.name(row.member);
        let action = plan.calls[index].action;
        let raw = if count == 0 {
            &[]
        } else {
            unsafe { slice::from_raw_parts(args, count) }
        };
        let args = raw
            .iter()
            .map(|v| unsafe { v.read() })
            .collect::<Option<smallvec::SmallVec<[_; 2]>>>()?;
        let crate::Target::Data(domain) = plan.calls[index].target else {
            return None;
        };
        domain
            .execute(session, owner, key, action, receiver, realm, &args)?
            .lower(session, realm)
    })
}
