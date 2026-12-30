mod trace;
use super::Event;
use chrono::{Local, TimeZone, Utc};
use std::io::{self, Write};

#[derive(Default)]
pub(in crate::logging) struct Clock {
    seconds: Option<u64>,
    prefix: String,
    pending_trace: Option<Event>,
}

impl Clock {
    pub(in crate::logging) fn loguru_batch(
        &mut self,
        out: &mut Vec<u8>,
        events: &[Event],
        color: bool,
    ) -> io::Result<()> {
        for event in events {
            if let Some(previous) = self.pending_trace.take()
                && !trace::is_shadowed_probe_unknown(&previous, event)
            {
                self.loguru(out, &previous, color)?;
            }
            if trace::is_probe_unknown(event) {
                self.pending_trace = Some(event.clone());
            } else {
                self.loguru(out, event, color)?;
            }
        }
        Ok(())
    }

    pub(in crate::logging) fn flush_pending(
        &mut self,
        out: &mut Vec<u8>,
        color: bool,
    ) -> io::Result<()> {
        if let Some(event) = self.pending_trace.take() {
            self.loguru(out, &event, color)?;
        }
        Ok(())
    }

    pub(in crate::logging) fn loguru(
        &mut self,
        out: &mut Vec<u8>,
        event: &Event,
        color: bool,
    ) -> io::Result<()> {
        let seconds = event.ts_us / 1_000_000;
        if self.seconds != Some(seconds) {
            let utc = Utc
                .timestamp_opt(seconds as i64, 0)
                .single()
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "timestamp out of range")
                })?;
            self.prefix = utc
                .with_timezone(&Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string();
            self.seconds = Some(seconds);
        }
        let millis = (event.ts_us % 1_000_000) / 1_000;
        if event.name == "web_api.trace" {
            return trace::render(out, event, &self.prefix, millis, color);
        }
        let level = if color {
            out.extend_from_slice(b"\x1b[32m");
            match event.level.as_str() {
                "TRACE" => "\x1b[36;1m",
                "DEBUG" => "\x1b[34;1m",
                "SUCCESS" => "\x1b[32;1m",
                "CRITICAL" => "\x1b[41;37;1m",
                "WARNING" => "\x1b[33;1m",
                "ERROR" => "\x1b[31;1m",
                _ => "\x1b[1m",
            }
        } else {
            ""
        };
        out.extend_from_slice(self.prefix.as_bytes());
        if color {
            write!(
                out,
                ".{millis:03}\x1b[0m | {level}{:<8}\x1b[0m | {thread}\x1b[0m | \x1b[35m{tag}\x1b[0m | \x1b[36m",
                event.level,
                thread = event.thread,
                tag = operation_tag(&event.name),
            )?;
        } else {
            write!(
                out,
                ".{millis:03} | {:<8} | {} | {} | ",
                event.level,
                event.thread,
                operation_tag(&event.name)
            )?;
        }
        write_module(out, &event.module);
        if event.line == 0 {
            write!(out, ":{}:-", event.function)?;
        } else {
            write!(out, ":{}:{}", event.function, event.line)?;
        }
        // Automatic runtime events historically used the tag as their
        // message. Once the tag has its own column, suppress that duplicate.
        let message = if event.message == event.name {
            None
        } else if event.message.is_empty() && !event.name.is_empty() {
            Some(event.name.as_str())
        } else {
            (!event.message.is_empty()).then_some(event.message.as_str())
        };
        let has_message = message.is_some();
        if color {
            out.extend_from_slice(b"\x1b[0m");
        }
        out.extend_from_slice(b" |");
        if color && (has_message || !event.fields.is_empty()) {
            out.extend_from_slice(level.as_bytes());
        }
        if has_message {
            out.push(b' ');
        }
        if let Some(message) = message {
            out.extend_from_slice(message.as_bytes());
        }
        for (key, value) in &event.fields {
            out.push(b' ');
            out.extend_from_slice(key.as_bytes());
            out.push(b'=');
            serde_json::to_writer(&mut *out, value)?;
        }
        if color {
            out.extend_from_slice(b"\x1b[0m");
        }
        out.push(10);
        Ok(())
    }
}

fn write_module(out: &mut Vec<u8>, module: &str) {
    let mut remaining = module;
    while let Some(index) = remaining.find("::") {
        out.extend_from_slice(&remaining.as_bytes()[..index]);
        out.push(b'.');
        remaining = &remaining[index + 2..];
    }
    out.extend_from_slice(remaining.as_bytes());
}

fn operation_tag(name: &str) -> &str {
    name.split('.')
        .next()
        .filter(|value| !value.is_empty())
        .unwrap_or(name)
}

pub(super) fn jsonl(out: &mut Vec<u8>, event: &Event) -> io::Result<()> {
    serde_json::to_writer(&mut *out, event)?;
    out.push(b'\n');
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn sample() -> Event {
        Event {
            run: 1,
            producer: 2,
            local: 3,
            ts_us: 1_735_000_000_007_000,
            level: "INFO".into(),
            thread: "Thread-3".into(),
            module: "pyv8c.network".into(),
            function: "request".into(),
            line: 86,
            name: "pyv8c.network".into(),
            message: "开始加载".into(),
            fields: BTreeMap::from([
                ("count".into(), serde_json::json!(3)),
                ("language".into(), serde_json::json!("zh-CN")),
            ]),
        }
    }

    #[test]
    fn jsonl_is_one_plain_json_record_per_line() {
        let event = sample();
        let mut row = Vec::new();
        jsonl(&mut row, &event).unwrap();
        assert!(row.ends_with(&[b'}', 10]));
        let decoded: serde_json::Value = serde_json::from_slice(&row).unwrap();
        assert_eq!(decoded["message"], "开始加载");
        assert_eq!(decoded["fields"]["count"], 3);
        assert!(decoded.get("crc").is_none());
        assert!(decoded.get("seq").is_none());
    }

    #[test]
    fn loguru_text_uses_source_coordinates_and_json_fields() {
        let mut event = sample();
        event.module = "pyv8c::network".into();
        event.message.clear();
        event.name = "network.response".into();
        let mut text = Vec::new();
        Clock::default().loguru(&mut text, &event, false).unwrap();
        let text = String::from_utf8(text).unwrap();
        assert!(text.contains(
            r##" | INFO     | Thread-3 | network | pyv8c.network:request:86 | network.response count=3 language="zh-CN""##
        ));
        assert_eq!(text.as_bytes().last(), Some(&10));
    }

    #[test]
    fn trace_loguru_line_keeps_page_realm_call_and_phase() {
        let mut event = sample();
        event.level = "TRACE".into();
        event.module = "pyv8c.trace".into();
        event.name = "web_api.trace".into();
        event.message.clear();
        event.fields = std::collections::BTreeMap::from([
            ("call_id".into(), serde_json::json!(17)),
            ("page_id".into(), serde_json::json!(3)),
            ("realm_id".into(), serde_json::json!(4)),
            ("kind".into(), serde_json::json!("get")),
            ("interface".into(), serde_json::json!("Navigator")),
            ("member".into(), serde_json::json!("language")),
            ("phase".into(), serde_json::json!("enter")),
            ("script".into(), serde_json::json!("app.js")),
            ("outcome".into(), serde_json::json!("call")),
            ("value".into(), serde_json::json!({"type":"undefined"})),
        ]);
        let mut text = Vec::new();
        Clock::default().loguru(&mut text, &event, false).unwrap();
        let text = String::from_utf8(text).unwrap();
        assert!(text.contains(
            " | TRACE    | Thread-3 | P3:R4 | GET  | navigator.language [enter #17] | app.js"
        ));
        assert!(!text.contains("undefined"));
    }

    #[test]
    fn trace_text_skips_only_marked_assignment_probes() {
        let mut event = sample();
        event.level = "TRACE".into();
        event.module = "pyv8c.trace".into();
        event.name = "web_api.trace".into();
        event.message.clear();
        event.fields = std::collections::BTreeMap::from([
            ("page_id".into(), serde_json::json!(1)),
            ("realm_id".into(), serde_json::json!(2)),
            ("kind".into(), serde_json::json!("descriptor")),
            ("interface".into(), serde_json::json!("HTMLInputElement")),
            ("member".into(), serde_json::json!("content")),
            ("style".into(), serde_json::json!("standard")),
            (
                "probe_origin".into(),
                serde_json::json!("assignment_resolution"),
            ),
            (
                "receiver".into(),
                serde_json::json!({"type":"object", "interface":"HTMLInputElement"}),
            ),
            ("value".into(), serde_json::json!(false)),
            ("outcome".into(), serde_json::json!("probe")),
        ]);
        let mut text = Vec::new();
        Clock::default().loguru(&mut text, &event, false).unwrap();
        assert!(text.is_empty());

        event.fields.insert("kind".into(), serde_json::json!("has"));
        Clock::default().loguru(&mut text, &event, false).unwrap();
        assert!(text.is_empty());

        event.fields.remove("probe_origin");
        Clock::default().loguru(&mut text, &event, false).unwrap();
        assert!(String::from_utf8(text).unwrap().contains("HAS"));
    }

    fn trace_event(
        sequence: u64,
        route: &str,
        outcome: &str,
        interface: &str,
        value: serde_json::Value,
    ) -> Event {
        let mut event = sample();
        event.level = "TRACE".into();
        event.module = "pyv8c.trace".into();
        event.name = "web_api.trace".into();
        event.message.clear();
        event.fields = BTreeMap::from([
            ("sequence".into(), serde_json::json!(sequence)),
            ("page_id".into(), serde_json::json!(1)),
            ("realm_id".into(), serde_json::json!(2)),
            ("generation".into(), serde_json::json!(3)),
            ("kind".into(), serde_json::json!("get")),
            ("interface".into(), serde_json::json!(interface)),
            ("member".into(), serde_json::json!("nodeName")),
            ("route".into(), serde_json::json!(route)),
            ("outcome".into(), serde_json::json!(outcome)),
            ("script".into(), serde_json::json!("sample.js")),
            ("line".into(), serde_json::json!(4)),
            ("column".into(), serde_json::json!(12)),
            (
                "receiver".into(),
                serde_json::json!({"type":"object", "interface":"HTMLInputElement", "id":7}),
            ),
            ("value".into(), value),
        ]);
        event
    }

    #[test]
    fn text_merges_only_adjacent_probe_unknown_with_real_binding_result() {
        let probe = trace_event(
            10,
            "property",
            "probe",
            "HTMLInputElement",
            serde_json::json!({"type":"unknown"}),
        );
        let result = trace_event(
            11,
            "rust_service",
            "return",
            "Node",
            serde_json::json!("INPUT"),
        );
        assert!(trace::is_shadowed_probe_unknown(&probe, &result));
        let mut text = Vec::new();
        Clock::default()
            .loguru_batch(&mut text, &[probe.clone(), result.clone()], false)
            .unwrap();
        let text = String::from_utf8(text).unwrap();
        assert!(!text.contains("<unknown>"));
        assert!(text.contains("→ \"INPUT\""));

        let mut rows = Vec::new();
        jsonl(&mut rows, &probe).unwrap();
        jsonl(&mut rows, &result).unwrap();
        assert_eq!(rows.iter().filter(|byte| **byte == b'\n').count(), 2);
    }

    #[test]
    fn text_keeps_unknown_without_matching_followup() {
        let probe = trace_event(
            10,
            "property",
            "probe",
            "HTMLInputElement",
            serde_json::json!({"type":"unknown"}),
        );
        let unrelated = trace_event(
            12,
            "rust_service",
            "return",
            "Node",
            serde_json::json!("INPUT"),
        );
        let mut text = Vec::new();
        Clock::default()
            .loguru_batch(&mut text, &[probe, unrelated], false)
            .unwrap();
        let text = String::from_utf8(text).unwrap();
        assert!(text.contains("<unknown>"));
        assert!(text.contains("→ \"INPUT\""));
    }
}
