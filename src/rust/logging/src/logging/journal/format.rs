use super::Event;
use chrono::{Local, TimeZone, Utc};
use std::io::{self, Write};

#[derive(Default)]
pub(in crate::logging) struct Clock {
    seconds: Option<u64>,
    prefix: String,
}

impl Clock {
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
        let millis = (event.ts_us % 1_000_000) / 1_000;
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
        let message = if event.name == "web_api.trace" || event.message == event.name {
            None
        } else if event.message.is_empty() && !event.name.is_empty() {
            Some(event.name.as_str())
        } else {
            (!event.message.is_empty()).then_some(event.message.as_str())
        };
        let has_message = event.name == "web_api.trace" || message.is_some();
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
        if event.name == "web_api.trace" {
            write_trace(out, &event.fields)?;
        } else if let Some(message) = message {
            out.extend_from_slice(message.as_bytes());
        }
        if event.name != "web_api.trace" {
            for (key, value) in &event.fields {
                out.push(b' ');
                out.extend_from_slice(key.as_bytes());
                out.push(b'=');
                serde_json::to_writer(&mut *out, value)?;
            }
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

fn write_trace(
    out: &mut Vec<u8>,
    fields: &std::collections::BTreeMap<String, serde_json::Value>,
) -> io::Result<()> {
    let text = |key: &str| {
        fields
            .get(key)
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
    };
    let verb = match text("kind") {
        "get" => "GET",
        "set" => "SET",
        "construct" => "NEW",
        "method" => "CALL",
        "has" => "HAS",
        "descriptor" => "DESCRIPTOR",
        "define" => "DEFINE",
        "delete" => "DELETE",
        other => other,
    };
    let call_id = fields
        .get("call_id")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or_default();
    let page = fields
        .get("page_id")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or_default();
    let realm = fields
        .get("realm_id")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or_default();
    write!(
        out,
        "{verb} P{page}:R{realm} #{call_id} {}.{}",
        text("interface"),
        text("member")
    )?;
    if let Some(script) = fields.get("script").and_then(serde_json::Value::as_str) {
        write!(out, " [{}]", script)?;
    }
    if text("phase") == "enter" {
        out.extend_from_slice(b" [enter]");
    }
    if let Some(args) = fields
        .get("arguments")
        .and_then(serde_json::Value::as_array)
        && !args.is_empty()
    {
        write!(
            out,
            "({})",
            args.iter()
                .map(serde_json::Value::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        )?;
    }
    match text("outcome") {
        "throw" => write!(
            out,
            " ! {}",
            fields.get("error").unwrap_or(&serde_json::Value::Null)
        )?,
        "probe" => write!(
            out,
            " = {}",
            fields.get("value").unwrap_or(&serde_json::Value::Null)
        )?,
        _ => write!(
            out,
            " → {}",
            fields.get("value").unwrap_or(&serde_json::Value::Null)
        )?,
    }
    if matches!(text("route"), "unimplemented" | "unimplemented_promise") {
        out.extend_from_slice(b" [unimplemented]");
    }
    if fields.get("truncated").and_then(serde_json::Value::as_bool) == Some(true) {
        out.extend_from_slice(b" [truncated]");
    }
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
        assert!(text.contains("GET P3:R4 #17 Navigator.language [app.js] [enter]"));
    }
}
