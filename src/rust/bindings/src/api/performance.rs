//! Per-Realm Performance Timeline (marks and measures). Live entry wrappers
//! preserve JS identity (`===`), while timeline records survive wrapper GC.
use crate::bridge::arguments::{Arg, DataObject, Input, Inputs, Return, Session};
use crate::runtime::objects::Cleanup;
use Input::*;
use pyv8c_web::{Action, Object};
use std::{collections::HashMap, sync::Arc};

const MARK_OPTIONS: Input = Dictionary(
    "PerformanceMarkOptions",
    &[
        ("detail", Optional(&AnyNull, None)),
        ("startTime", Optional(&Double, None)),
    ],
);
const START_OR_END: Input = Union(&[Text, Double]);
const MEASURE_OPTIONS: Input = Dictionary(
    "PerformanceMeasureOptions",
    &[
        ("detail", Optional(&AnyNull, None)),
        ("duration", Optional(&Double, None)),
        ("end", Optional(&START_OR_END, None)),
        ("start", Optional(&START_OR_END, None)),
    ],
);

pub(crate) fn dom_signature(
    owner: &str,
    key: &str,
    action: pyv8c_web::Action,
) -> Option<&'static [pyv8c_web::protocol::service::Param]> {
    use pyv8c_web::Action;
    match (owner, key, action) {
        ("Performance", "now", Action::Method) | ("Performance", "timeOrigin", Action::Get) => {
            Some(&[])
        }

        _ => None,
    }
}

#[derive(Clone)]
struct EntryData {
    name: String,
    entry_type: &'static str,
    start_time: f64,
    duration: f64,
    navigation_id: u64,
    detail: Option<Vec<u8>>,
}

struct EntryRecord {
    handle: Option<u64>,
    data: Arc<EntryData>,
}

struct TimelineEntries {
    realm: u32,
    entries: Vec<EntryRecord>,
    resource_buffer_size: u32,
}

#[derive(Default)]
pub(crate) struct State {
    // A retained wrapper keeps its original clock even after document retirement.
    clocks: HashMap<u64, pyv8c_web::runtime::timing::TimeOrigin>,
    timelines: HashMap<u64, TimelineEntries>,
    entry_owner: HashMap<u64, (u64, usize)>,
}

impl State {
    pub(crate) fn register(
        &mut self,
        performance_handle: u64,
        realm: u32,
        clock: pyv8c_web::runtime::timing::TimeOrigin,
    ) {
        self.clocks.insert(performance_handle, clock);
        self.timelines.insert(
            performance_handle,
            TimelineEntries {
                realm,
                entries: Vec::new(),
                resource_buffer_size: 250,
            },
        );
    }

    pub(crate) fn release(&mut self, handle: u64) {
        self.clocks.remove(&handle);
        self.timelines.remove(&handle);
        if let Some((perf, index)) = self.entry_owner.remove(&handle)
            && let Some(timeline) = self.timelines.get_mut(&perf)
            && let Some(record) = timeline.entries.get_mut(index)
            && record.handle == Some(handle)
        {
            record.handle = None;
        }
    }

    pub(crate) fn retire(&mut self, realm: u32) {
        let removed: Vec<u64> = self
            .timelines
            .iter()
            .filter_map(|(&id, t)| (t.realm == realm).then_some(id))
            .collect();
        for id in removed {
            self.timelines.remove(&id);
        }
        self.entry_owner
            .retain(|_, (perf, _)| self.timelines.contains_key(perf));
    }
}

pub(crate) fn signature(owner: &str, key: &str, action: Action) -> Option<Inputs> {
    use Action::*;
    Some(match (owner, key, action) {
        ("Performance", "toJSON", Method)
        | ("Performance", "getEntries" | "clearResourceTimings", Method)
        | ("PerformanceEntry", "toJSON", Method)
        | (
            "PerformanceEntry",
            "name" | "entryType" | "startTime" | "duration" | "navigationId",
            Get,
        )
        | ("PerformanceMark" | "PerformanceMeasure", "detail", Get) => &[],
        ("Performance", "getEntriesByType", Method) => &[Text],
        ("Performance", "getEntriesByName", Method) => &[Text, Optional(&Text, None)],
        ("Performance", "clearMarks" | "clearMeasures", Method) => &[Optional(&Text, None)],
        ("Performance", "setResourceTimingBufferSize", Method) => &[Unsigned],
        ("Performance", "mark", Method) => &[Text, MARK_OPTIONS],
        ("PerformanceMark", "constructor", Construct) => &[Text, MARK_OPTIONS],
        ("Performance", "measure", Method) => &[
            Text,
            Optional(&Union(&[Text, MEASURE_OPTIONS]), Some("{}")),
            Optional(&Text, None),
        ],
        _ => return None,
    })
}

fn entry_object(data: Arc<EntryData>) -> Object {
    let brand = if data.entry_type == "mark" {
        "PerformanceMark"
    } else {
        "PerformanceMeasure"
    };
    Object::host_object_with_base(brand, "PerformanceEntry", data)
}

fn entry_json(session: &Session, data: &EntryData) -> Vec<u16> {
    let mut json = serde_json::json!({
        "name": data.name,
        "entryType": data.entry_type,
        "startTime": data.start_time,
        "duration": data.duration,
    });
    let plan = &session.plan;
    if let Some(&id) = plan.classes.get("PerformanceEntry") {
        let entry = &plan.interfaces[id as usize];
        if plan.members[entry.first as usize..][..entry.count as usize]
            .iter()
            .any(|field| plan.name(field.name) == "navigationId")
        {
            json["navigationId"] = data.navigation_id.into();
        }
    }
    json.to_string().encode_utf16().collect()
}

fn now_for(session: &Session, realm: u32) -> f64 {
    session
        .timelines
        .get(&realm)
        .and_then(|t| t.clock.read("now"))
        .unwrap_or(0.0)
}

fn resolve_mark(entries: &[EntryRecord], name: &str) -> Result<f64, Return> {
    entries
        .iter()
        .rev()
        .find(|r| r.data.entry_type == "mark" && r.data.name == name)
        .map(|r| r.data.start_time)
        .ok_or_else(|| {
            Return::Exception(
                "SyntaxError",
                "Failed to execute 'measure' on 'Performance': The mark does not exist.",
            )
        })
}

fn parse_detail(arg: &Arg<'_>) -> Option<Vec<u8>> {
    match arg {
        Arg::Serialized(bytes) => Some(bytes.to_vec()),
        _ => None,
    }
}

fn parse_mark_args(
    args: &[Arg<'_>],
    default_start: f64,
) -> Result<(String, f64, Option<Vec<u8>>), Return> {
    let [Arg::Text(name), detail_arg, start_arg] = args else {
        return Err(Return::TypeError("Invalid mark arguments"));
    };
    let start_time = match start_arg {
        Arg::Missing => default_start,
        Arg::Number(n) => {
            if !n.is_finite() || *n < 0.0 {
                return Err(Return::TypeError(
                    "Failed to execute 'mark' on 'Performance': 'startTime' cannot be negative.",
                ));
            }
            *n
        }
        _ => return Err(Return::TypeError("Invalid startTime")),
    };
    Ok((
        String::from_utf16_lossy(name),
        start_time,
        parse_detail(detail_arg),
    ))
}

fn resolve_endpoint(entries: &[EntryRecord], arg: &Arg<'_>, label: &str) -> Result<f64, Return> {
    match arg {
        Arg::Text(units) => resolve_mark(entries, &String::from_utf16_lossy(units)),
        Arg::Number(n) => {
            if !n.is_finite() || *n < 0.0 {
                return Err(Return::TypeError(match label {
                    "start" => "The 'start' timestamp cannot be negative.",
                    _ => "The 'end' timestamp cannot be negative.",
                }));
            }
            Ok(*n)
        }
        _ => Err(Return::TypeError("Invalid measure timestamp")),
    }
}

fn collect_entries(
    session: &mut Session,
    perf_handle: u64,
    name_filter: Option<&str>,
    type_filter: Option<&str>,
) -> Option<Return> {
    let indices: Vec<(usize, f64)> = session
        .performance
        .timelines
        .get(&perf_handle)?
        .entries
        .iter()
        .enumerate()
        .filter(|(_, r)| {
            name_filter.is_none_or(|n| r.data.name == n)
                && type_filter.is_none_or(|t| r.data.entry_type == t)
        })
        .map(|(i, r)| (i, r.data.start_time))
        .collect();
    let mut ordered = indices;
    ordered.sort_by(|a, b| a.1.total_cmp(&b.1));
    let mut out = Vec::with_capacity(ordered.len());
    for (idx, _) in ordered {
        let (existing, data) = {
            let record = &session.performance.timelines.get(&perf_handle)?.entries[idx];
            (record.handle, record.data.clone())
        };
        let handle = if let Some(id) = existing
            && session.objects.contains_key(&id)
        {
            id
        } else {
            let id = session.insert_owned(Cleanup::Performance, entry_object(data));
            if let Some(timeline) = session.performance.timelines.get_mut(&perf_handle)
                && let Some(record) = timeline.entries.get_mut(idx)
            {
                record.handle = Some(id);
                session
                    .performance
                    .entry_owner
                    .insert(id, (perf_handle, idx));
            }
            id
        };
        let iface = session.objects.get(&handle)?.interface();
        let brand = *session.plan.classes.get(iface)?;
        out.push(DataObject { handle, brand });
    }
    Some(Return::Objects(out))
}

pub(crate) fn execute(
    session: &mut Session,
    owner: &str,
    key: &str,
    _action: Action,
    receiver: u64,
    realm: u32,
    args: &[Arg<'_>],
) -> Option<Return> {
    if owner == "PerformanceMark" && key == "constructor" {
        let default_start = now_for(session, realm);
        let (name, start_time, detail) = match parse_mark_args(args, default_start) {
            Ok(v) => v,
            Err(e) => return Some(e),
        };
        let data = Arc::new(EntryData {
            name,
            entry_type: "mark",
            start_time,
            duration: 0.0,
            navigation_id: 0,
            detail,
        });
        return Some(Return::Bind(entry_object(data)));
    }
    if matches!(
        owner,
        "PerformanceEntry" | "PerformanceMark" | "PerformanceMeasure"
    ) {
        let data = session.objects.typed::<Arc<EntryData>>(receiver)?;
        return Some(match key {
            "name" => Return::Text(data.name.encode_utf16().collect()),
            "entryType" => Return::Text(data.entry_type.encode_utf16().collect()),
            "startTime" => Return::Number(data.start_time),
            "duration" => Return::Number(data.duration),
            "navigationId" => Return::Number(data.navigation_id as f64),
            "detail" => match &data.detail {
                Some(bytes) => Return::Serialized(bytes.clone(), 1),
                None => Return::Null,
            },
            "toJSON" => Return::Json(entry_json(session, data)),
            _ => return None,
        });
    }
    match key {
        "toJSON" => {
            let origin = session
                .timelines
                .get(&session.performance.timelines.get(&receiver)?.realm)
                .and_then(|t| t.clock.read("timeOrigin"))
                .unwrap_or(0.0);
            Some(Return::Json(
                serde_json::json!({ "timeOrigin": origin })
                    .to_string()
                    .encode_utf16()
                    .collect(),
            ))
        }
        "mark" => {
            let timeline_realm = session.performance.timelines.get(&receiver)?.realm;
            let default_start = now_for(session, timeline_realm);
            let (name, start_time, detail) = match parse_mark_args(args, default_start) {
                Ok(v) => v,
                Err(e) => return Some(e),
            };
            let data = Arc::new(EntryData {
                name,
                entry_type: "mark",
                start_time,
                duration: 0.0,
                navigation_id: 0,
                detail,
            });
            let id = session.insert_owned(Cleanup::Performance, entry_object(data.clone()));
            let timeline = session.performance.timelines.get_mut(&receiver)?;
            let idx = timeline.entries.len();
            timeline.entries.push(EntryRecord {
                handle: Some(id),
                data,
            });
            session.performance.entry_owner.insert(id, (receiver, idx));
            Some(Return::Object(id))
        }
        "measure" => {
            let timeline_realm = session.performance.timelines.get(&receiver)?.realm;
            let now = now_for(session, timeline_realm);
            let Some((Arg::Text(name_units), rest)) = args.split_first() else {
                return Some(Return::TypeError("Invalid measure name"));
            };
            let name = String::from_utf16_lossy(name_units);
            let entries = &session.performance.timelines.get(&receiver)?.entries;
            let computed = match rest {
                [
                    Arg::Group(4),
                    detail_arg,
                    dur_arg,
                    end_arg,
                    start_arg,
                    end_mark,
                ] => {
                    let has_dur = !matches!(dur_arg, Arg::Missing);
                    let has_end = !matches!(end_arg, Arg::Missing);
                    let has_start = !matches!(start_arg, Arg::Missing);
                    let has_end_mark = !matches!(end_mark, Arg::Missing);
                    if has_end_mark && (has_start || has_dur || has_end) {
                        Err(Return::TypeError(
                            "If a non-empty PerformanceMeasureOptions object is passed, endMark must not be passed.",
                        ))
                    } else if has_start && has_dur && has_end {
                        Err(Return::TypeError(
                            "Cannot specify all three of 'start', 'duration', and 'end'.",
                        ))
                    } else if has_dur && !has_start && !has_end {
                        Err(Return::TypeError(
                            "Cannot specify 'duration' without 'start' or 'end'.",
                        ))
                    } else {
                        let dur_val = match dur_arg {
                            Arg::Missing => None,
                            Arg::Number(d) if d.is_finite() => Some(*d),
                            _ => return Some(Return::TypeError("Invalid duration")),
                        };
                        let start_opt = if has_start {
                            Some(resolve_endpoint(entries, start_arg, "start"))
                        } else {
                            None
                        };
                        let end_opt = if has_end {
                            Some(resolve_endpoint(entries, end_arg, "end"))
                        } else if let Arg::Text(end_units) = end_mark {
                            Some(resolve_mark(entries, &String::from_utf16_lossy(end_units)))
                        } else {
                            None
                        };
                        match (start_opt, dur_val, end_opt) {
                            (Some(Err(e)), _, _) | (_, _, Some(Err(e))) => Err(e),
                            (Some(Ok(s)), Some(d), None) => Ok((s, d)),
                            (None, Some(d), Some(Ok(e))) => Ok((e - d, d)),
                            (Some(Ok(s)), None, Some(Ok(e))) => Ok((s, e - s)),
                            (Some(Ok(s)), None, None) => Ok((s, now - s)),
                            (None, None, Some(Ok(e))) => Ok((0.0, e)),
                            (None, None, None) => Ok((0.0, now)),
                            (Some(Ok(_)), Some(_), Some(Ok(_))) | (None, Some(_), None) => {
                                unreachable!()
                            }
                        }
                        .map(|(s, d)| (s, d, parse_detail(detail_arg)))
                    }
                }
                [Arg::Text(start_units), end_arg] => {
                    let start = resolve_mark(entries, &String::from_utf16_lossy(start_units));
                    let end = match end_arg {
                        Arg::Missing => Ok(now),
                        Arg::Text(end_units) => {
                            resolve_mark(entries, &String::from_utf16_lossy(end_units))
                        }
                        _ => Err(Return::TypeError("Invalid endMark")),
                    };
                    start.and_then(|s| end.map(|e| (s, e - s, None)))
                }
                _ => Err(Return::TypeError("Invalid measure arguments")),
            };
            let (start_time, duration, detail) = match computed {
                Ok(v) => v,
                Err(e) => return Some(e),
            };
            let data = Arc::new(EntryData {
                name,
                entry_type: "measure",
                start_time,
                duration,
                navigation_id: 0,
                detail,
            });
            let id = session.insert_owned(Cleanup::Performance, entry_object(data.clone()));
            let timeline = session.performance.timelines.get_mut(&receiver)?;
            let idx = timeline.entries.len();
            timeline.entries.push(EntryRecord {
                handle: Some(id),
                data,
            });
            session.performance.entry_owner.insert(id, (receiver, idx));
            Some(Return::Object(id))
        }
        "getEntries" => collect_entries(session, receiver, None, None),
        "getEntriesByType" => {
            let [Arg::Text(kind)] = args else {
                return None;
            };
            let kind = String::from_utf16_lossy(kind);
            collect_entries(session, receiver, None, Some(&kind))
        }
        "getEntriesByName" => {
            let [Arg::Text(name), kind] = args else {
                return None;
            };
            let name = String::from_utf16_lossy(name);
            let kind = match kind {
                Arg::Text(t) => Some(String::from_utf16_lossy(t)),
                Arg::Missing => None,
                _ => return None,
            };
            collect_entries(session, receiver, Some(&name), kind.as_deref())
        }
        "clearMarks" | "clearMeasures" => {
            let target_type = if key == "clearMarks" {
                "mark"
            } else {
                "measure"
            };
            let name = match args {
                [Arg::Text(t)] => Some(String::from_utf16_lossy(t)),
                [Arg::Missing] => None,
                _ => return None,
            };
            let timeline = session.performance.timelines.get_mut(&receiver)?;
            timeline.entries.retain(|r| {
                !(r.data.entry_type == target_type
                    && name.as_deref().is_none_or(|n| r.data.name == n))
            });
            session.performance.entry_owner.clear();
            for (&perf, t) in &session.performance.timelines {
                for (idx, r) in t.entries.iter().enumerate() {
                    if let Some(id) = r.handle {
                        session.performance.entry_owner.insert(id, (perf, idx));
                    }
                }
            }
            Some(Return::Undefined)
        }
        "clearResourceTimings" => {
            let _ = session.performance.timelines.get_mut(&receiver)?;
            Some(Return::Undefined)
        }
        "setResourceTimingBufferSize" => {
            let [Arg::Number(n)] = args else {
                return None;
            };
            let size = n.trunc().rem_euclid(4_294_967_296.0) as u32;
            session
                .performance
                .timelines
                .get_mut(&receiver)?
                .resource_buffer_size = size;
            Some(Return::Undefined)
        }
        _ => None,
    }
}

impl Session {
    pub(crate) fn performance_value(
        &mut self,
        receiver: u64,
        key: u32,
    ) -> Option<crate::bridge::service::Output> {
        use crate::bridge::service::Value;
        let number = self
            .performance
            .clocks
            .get(&receiver)?
            .read(self.plan.name(key))?;
        self.output(Value::Number(number))
    }
}
