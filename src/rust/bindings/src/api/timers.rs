use crate::{
    bridge::effects::{Args, Kind, Output},
    diagnostics::{Reporter, runtime_log},
    runtime::session::Session,
};
pub(crate) fn invoke(session: &mut Session, key: &str, args: &Args) -> Option<Output> {
    let reporter = Reporter::for_session(session);
    if key == "queueMicrotask" {
        runtime_log!(reporter, 0, "microtask.enqueued", {"realm":args.argument});
        return Some(Output::new(Kind::Enqueue, 0));
    }
    let timeline = session
        .timelines
        .get_mut(&u32::try_from(args.argument).ok()?)?;
    match key {
        "setTimeout" | "setInterval" => {
            if args.present == 0 {
                return Some(Output::new(Kind::Integer, 0));
            }
            let id = timeline.timers.schedule(
                args.bits as i32,
                key == "setInterval",
                std::time::Instant::now(),
            )?;
            runtime_log!(reporter, 0, "timer.scheduled", {"realm":args.argument,"timer":id,"delay_ms":args.bits as i32,"repeat":key == "setInterval"});
            Some(Output::new(Kind::Schedule, id.into()))
        }
        "clearTimeout" | "clearInterval" if timeline.timers.cancel(args.bits) => {
            runtime_log!(reporter, 0, "timer.cancelled", {"realm":args.argument,"timer":args.bits});
            Some(Output::new(Kind::Cancel, args.bits.into()))
        }
        "clearTimeout" | "clearInterval" => Some(Output::default()),
        _ => None,
    }
}
