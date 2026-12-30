//! Human-readable Web API traces. JSONL uses the original structured fields.
use super::Event;
use serde_json::Value;
use std::io::{self, Write};

fn field<'a>(event: &'a Event, key: &str) -> &'a Value {
    event.fields.get(key).unwrap_or(&Value::Null)
}

fn text<'a>(event: &'a Event, key: &str) -> &'a str {
    field(event, key).as_str().unwrap_or("")
}

fn receiver_id(event: &Event) -> Option<u64> {
    field(event, "receiver")["id"]
        .as_u64()
        .filter(|id| *id != 0)
}

fn same_location(previous: &Event, current: &Event) -> bool {
    ["script", "script_id", "line", "column"]
        .into_iter()
        .all(|key| field(previous, key) == field(current, key))
}

/// Returns whether a property probe is immediately superseded by the Rust/native
/// binding result for the same read. The probe is kept in JSONL, but hiding it
/// from human text avoids showing two values for one JavaScript access.
pub(super) fn is_probe_unknown(event: &Event) -> bool {
    event.name == "web_api.trace"
        && text(event, "route") == "property"
        && text(event, "kind") == "get"
        && text(event, "outcome") == "probe"
        && field(event, "value")["type"] == "unknown"
}

pub(super) fn is_shadowed_probe_unknown(previous: &Event, current: &Event) -> bool {
    if !is_probe_unknown(previous)
        || current.name != "web_api.trace"
        || text(current, "kind") != "get"
        || text(current, "outcome") == "probe"
        || !matches!(
            text(current, "route"),
            "environment"
                | "global_reference"
                | "rust_value"
                | "rust_dictionary"
                | "rust_effect"
                | "rust_data"
                | "rust_service"
        )
        || field(current, "value")["type"] == "unknown"
        || field(previous, "page_id") != field(current, "page_id")
        || field(previous, "realm_id") != field(current, "realm_id")
        || field(previous, "generation") != field(current, "generation")
        || field(previous, "sequence")
            .as_u64()
            .and_then(|n| n.checked_add(1))
            != field(current, "sequence").as_u64()
        || text(previous, "member") != text(current, "member")
        || !same_location(previous, current)
    {
        return false;
    }

    match (receiver_id(previous), receiver_id(current)) {
        (Some(left), Some(right)) => left == right,
        _ => field(previous, "receiver") == field(current, "receiver"),
    }
}

struct Line<'a> {
    out: &'a mut Vec<u8>,
    color: bool,
    detailed: bool,
}

impl Line<'_> {
    fn paint(&mut self, code: &str) -> io::Result<()> {
        if self.color {
            write!(self.out, "\x1b[{code}m")?;
        }
        Ok(())
    }
    // Source names, errors and Symbol descriptions can contain control characters.
    fn plain(&mut self, s: &str) -> io::Result<()> {
        if s.chars().any(char::is_control) {
            for ch in s.chars() {
                if ch.is_control() {
                    write!(self.out, "{}", ch.escape_debug())?;
                } else {
                    write!(self.out, "{ch}")?;
                }
            }
        } else {
            self.out.extend_from_slice(s.as_bytes());
        }
        Ok(())
    }
    fn location(
        &mut self,
        script: &str,
        id: &Value,
        line: &Value,
        column: &Value,
    ) -> io::Result<()> {
        if !script.is_empty() {
            self.plain(script)?;
        } else if let Some(id) = id.as_u64() {
            write!(self.out, "VM{id}")?;
        } else {
            write!(self.out, "<anonymous>")?;
        }
        if let Some(n) = line.as_u64() {
            write!(self.out, ":{n}")?;
            if let Some(c) = column.as_u64() {
                write!(self.out, ":{c}")?;
            }
        }
        Ok(())
    }
    fn object(&mut self, value: &Value, fallback: &str, receiver: bool) -> io::Result<()> {
        let brand = value["interface"].as_str().unwrap_or(fallback);
        let name = if receiver && !self.detailed {
            match brand {
                "Window" => "window",
                "Navigator" | "WorkerNavigator" => "navigator",
                "Document" | "HTMLDocument" => "document",
                "Screen" => "screen",
                "Performance" => "performance",
                "Location" => "location",
                "History" => "history",
                "Console" => "console",
                _ => brand,
            }
        } else {
            brand
        };
        self.plain(name)?;
        if self.detailed
            && let Some(id) = value["id"].as_u64().filter(|id| *id != 0)
        {
            write!(self.out, "#{id}")?;
        }
        Ok(())
    }
    fn value(&mut self, v: &Value) -> io::Result<()> {
        let kind = v["type"].as_str().unwrap_or("");
        let text = v["value"].as_str().unwrap_or("");
        self.paint(match v {
            Value::String(_) => "32",
            Value::Number(_) | Value::Bool(_) => "33",
            Value::Null => "90",
            _ => match kind {
                "number" | "bigint" => "33",
                "error" => "31",
                "missing" | "undefined" | "redacted" | "unknown" => "90",
                _ => "36",
            },
        })?;
        match v {
            Value::Number(n) if n.is_f64() => write!(self.out, "{}", n.as_f64().unwrap())?,
            Value::Object(_) => match kind {
                "object" => self.object(v, "Object", false)?,
                "function" => {
                    write!(self.out, "ƒ ")?;
                    self.plain(text)?;
                    write!(self.out, "()")?;
                }
                "proxy" => write!(self.out, "Proxy")?,
                "promise" => write!(self.out, "Promise")?,
                "symbol" => {
                    write!(self.out, "Symbol(")?;
                    self.plain(text)?;
                    self.out.push(b')');
                }
                "bigint" if text.is_empty() => write!(self.out, "BigInt")?,
                "bigint" => write!(self.out, "{text}n")?,
                "number" => self.plain(text)?,
                "error" => self.plain(if text.is_empty() {
                    "Error"
                } else {
                    text.strip_prefix("Uncaught ").unwrap_or(text)
                })?,
                "undefined" => write!(self.out, "undefined")?,
                "missing" => write!(self.out, "<missing>")?,
                "redacted" => write!(self.out, "[redacted]")?,
                _ if v["length"].is_u64() => write!(self.out, "{kind}({})", v["length"])?,
                _ => write!(self.out, "<unknown>")?,
            },
            _ => serde_json::to_writer(&mut *self.out, v)?,
        }
        self.paint("0")
    }
    fn member(&mut self, key: &str) -> io::Result<()> {
        let start = |c: char| c.is_alphabetic() || matches!(c, '_' | '$');
        if key.starts_with(start) && key.chars().all(|c| start(c) || c.is_ascii_digit()) {
            write!(self.out, ".{key}")?;
        } else {
            self.out.push(b'[');
            serde_json::to_writer(&mut *self.out, key)?;
            self.out.push(b']');
        }
        Ok(())
    }
    fn expression(
        &mut self,
        kind: &str,
        interface: &str,
        member: &str,
        receiver: &Value,
        args: &Value,
    ) -> io::Result<()> {
        match kind {
            "construct" => write!(self.out, "new {interface}")?,
            "has" => {
                serde_json::to_writer(&mut *self.out, member)?;
                write!(self.out, " in ")?;
                self.object(receiver, interface, true)?;
            }
            "descriptor" | "define" => {
                write!(
                    self.out,
                    "Object.{}(",
                    if kind == "descriptor" {
                        "getOwnPropertyDescriptor"
                    } else {
                        "defineProperty"
                    }
                )?;
                self.object(receiver, interface, true)?;
                write!(self.out, ", ")?;
                serde_json::to_writer(&mut *self.out, member)?;
                self.out.push(b')');
            }
            _ => {
                if kind == "delete" {
                    write!(self.out, "delete ")?;
                }
                self.object(receiver, interface, true)?;
                self.member(member)?;
            }
        }
        if matches!(kind, "method" | "construct") {
            self.out.push(b'(');
            if let Some(args) = args.as_array() {
                for (i, arg) in args.iter().enumerate() {
                    if i > 0 {
                        write!(self.out, ", ")?;
                    }
                    self.value(arg)?;
                }
            }
            self.out.push(b')');
        }
        Ok(())
    }
}

pub(super) fn render(
    out: &mut Vec<u8>,
    event: &Event,
    prefix: &str,
    millis: u64,
    color: bool,
) -> io::Result<()> {
    let field = |key: &str| event.fields.get(key).unwrap_or(&Value::Null);
    let text = |key: &str| field(key).as_str().unwrap_or("");
    let kind = text("kind");
    // Keep both probes in JSONL. The original SET is sufficient in text.
    if matches!(kind, "descriptor" | "has") && text("probe_origin") == "assignment_resolution" {
        return Ok(());
    }
    let (verb, tint) = match kind {
        "get" => ("GET", "36"),
        "set" => ("SET", "33"),
        "construct" => ("NEW", "35"),
        "method" => ("CALL", "34;1"),
        "has" => ("HAS", "36"),
        "descriptor" => ("DESC", "36"),
        "define" => ("DEF", "33"),
        "delete" => ("DEL", "33"),
        _ => ("?", "90"),
    };
    let compact = text("style") == "compact";
    let mut line = Line {
        out,
        color,
        detailed: text("style") == "detailed",
    };
    let clock = if compact {
        prefix.rsplit(' ').next().unwrap_or(prefix)
    } else {
        prefix
    };
    line.paint("32")?;
    write!(line.out, "{clock}.{millis:03}")?;
    line.paint("0")?;
    if !compact {
        write!(line.out, " | ")?;
        line.paint("36;1")?;
        write!(line.out, "TRACE   ")?;
        line.paint("0")?;
        write!(line.out, " | ")?;
        line.paint("90")?;
        line.plain(&event.thread)?;
        line.paint("0")?;
    }
    write!(line.out, " | ")?;
    line.paint("90")?;
    write!(line.out, "P{}:R{}", field("page_id"), field("realm_id"))?;
    line.paint("0")?;
    write!(line.out, " | ")?;
    line.paint(tint)?;
    write!(line.out, "{verb:<4}")?;
    line.paint("0")?;
    write!(line.out, " | ")?;
    line.expression(
        kind,
        text("interface"),
        text("member"),
        field("receiver"),
        field("arguments"),
    )?;
    let enter = text("phase") == "enter";
    let value = field("value");
    if kind == "set" {
        write!(line.out, " = ")?;
        line.value(value)?;
    }
    if text("outcome") == "throw" {
        line.paint("31;1")?;
        write!(line.out, " → ! ")?;
        line.value(field("error"))?;
    } else if !enter && kind != "set" {
        match kind {
            "define" | "delete" => write!(line.out, " [probe]")?,
            "descriptor" if value.is_boolean() => write!(
                line.out,
                " → {}",
                if value == true {
                    "<present>"
                } else {
                    "undefined"
                }
            )?,
            _ => {
                write!(line.out, " → ")?;
                line.value(value)?;
            }
        }
    }
    if let Some(id) = field("call_id").as_u64().filter(|id| *id > 0) {
        write!(line.out, " [{} #{id}]", text("phase"))?;
    }
    if matches!(text("route"), "unimplemented" | "unimplemented_promise") {
        line.paint("38;5;208")?;
        write!(line.out, " [unimplemented]")?;
        line.paint("0")?;
    }
    if field("truncated") == true {
        write!(line.out, " [truncated]")?;
    }
    let script = text("script");
    let source = if compact {
        ""
    } else if line.detailed {
        script
    } else {
        script
            .split(['?', '#'])
            .next()
            .unwrap_or_default()
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or_default()
    };
    if !source.is_empty()
        || (line.detailed && (field("script_id").is_u64() || field("line").is_u64()))
    {
        write!(line.out, " | ")?;
        line.paint("90")?;
        line.location(source, field("script_id"), field("line"), field("column"))?;
        let caller = field("caller");
        if line.detailed
            && let Some(url) = caller["script"].as_str()
        {
            write!(line.out, " ← ")?;
            line.location(
                url,
                &caller["script_id"],
                &caller["line"],
                &caller["column"],
            )?;
        }
        line.paint("0")?;
    }
    line.out.push(b'\n');
    Ok(())
}
