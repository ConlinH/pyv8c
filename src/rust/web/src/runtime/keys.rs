//! Pure Rust keyboard layout and chord mapping for host input hooks.

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeySpec {
    pub key: String,
    pub code: String,
    pub key_code: i32,
    pub location: u32,
    pub text: Option<String>,
    /// Bitmask: 1 = Alt, 2 = Control, 4 = Meta, 8 = Shift.
    pub modifier_bit: u8,
}

fn spec(
    key: &str,
    code: &str,
    key_code: i32,
    location: u32,
    text: Option<&str>,
    modifier_bit: u8,
) -> KeySpec {
    KeySpec {
        key: key.to_owned(),
        code: code.to_owned(),
        key_code,
        location,
        text: text.map(str::to_owned),
        modifier_bit,
    }
}

fn digit_shifted(d: u8) -> &'static str {
    match d {
        0 => ")",
        1 => "!",
        2 => "@",
        3 => "#",
        4 => "$",
        5 => "%",
        6 => "^",
        7 => "&",
        8 => "*",
        9 => "(",
        _ => "",
    }
}

fn punct_by_code(code: &str, shift: bool) -> Option<(&'static str, i32)> {
    Some(match code {
        "Minus" => (if shift { "_" } else { "-" }, 189),
        "Equal" => (if shift { "+" } else { "=" }, 187),
        "BracketLeft" => (if shift { "{" } else { "[" }, 219),
        "BracketRight" => (if shift { "}" } else { "]" }, 221),
        "Backslash" => (if shift { "|" } else { "\\" }, 220),
        "Semicolon" => (if shift { ":" } else { ";" }, 186),
        "Quote" => (if shift { "\"" } else { "'" }, 222),
        "Backquote" => (if shift { "~" } else { "`" }, 192),
        "Comma" => (if shift { "<" } else { "," }, 188),
        "Period" => (if shift { ">" } else { "." }, 190),
        "Slash" => (if shift { "?" } else { "/" }, 191),
        _ => return None,
    })
}

fn ascii_punct_code(ch: char) -> Option<(&'static str, i32)> {
    Some(match ch {
        '-' | '_' => ("Minus", 189),
        '=' | '+' => ("Equal", 187),
        '[' | '{' => ("BracketLeft", 219),
        ']' | '}' => ("BracketRight", 221),
        '\\' | '|' => ("Backslash", 220),
        ';' | ':' => ("Semicolon", 186),
        '\'' | '"' => ("Quote", 222),
        '`' | '~' => ("Backquote", 192),
        ',' | '<' => ("Comma", 188),
        '.' | '>' => ("Period", 190),
        '/' | '?' => ("Slash", 191),
        _ => return None,
    })
}

pub fn resolve_key(input: &str, shift: bool) -> Option<KeySpec> {
    if input.is_empty() {
        return None;
    }
    let named = match input {
        "Shift" | "ShiftLeft" => Some(spec("Shift", "ShiftLeft", 16, 1, None, 8)),
        "ShiftRight" => Some(spec("Shift", "ShiftRight", 16, 2, None, 8)),
        "Control" | "ControlLeft" => Some(spec("Control", "ControlLeft", 17, 1, None, 2)),
        "ControlRight" => Some(spec("Control", "ControlRight", 17, 2, None, 2)),
        "Alt" | "AltLeft" => Some(spec("Alt", "AltLeft", 18, 1, None, 1)),
        "AltRight" => Some(spec("Alt", "AltRight", 18, 2, None, 1)),
        "Meta" | "MetaLeft" => Some(spec("Meta", "MetaLeft", 91, 1, None, 4)),
        "MetaRight" => Some(spec("Meta", "MetaRight", 93, 2, None, 4)),
        "CapsLock" => Some(spec("CapsLock", "CapsLock", 20, 0, None, 0)),
        "NumLock" => Some(spec("NumLock", "NumLock", 144, 0, None, 0)),
        "ScrollLock" => Some(spec("ScrollLock", "ScrollLock", 145, 0, None, 0)),
        "Enter" => Some(spec("Enter", "Enter", 13, 0, Some("\r"), 0)),
        "NumpadEnter" => Some(spec("Enter", "NumpadEnter", 13, 3, Some("\r"), 0)),
        "Tab" => Some(spec("Tab", "Tab", 9, 0, None, 0)),
        "Backspace" => Some(spec("Backspace", "Backspace", 8, 0, None, 0)),
        "Delete" => Some(spec("Delete", "Delete", 46, 0, None, 0)),
        "Escape" => Some(spec("Escape", "Escape", 27, 0, None, 0)),
        "Space" | " " => Some(spec(" ", "Space", 32, 0, Some(" "), 0)),
        "ArrowLeft" => Some(spec("ArrowLeft", "ArrowLeft", 37, 0, None, 0)),
        "ArrowUp" => Some(spec("ArrowUp", "ArrowUp", 38, 0, None, 0)),
        "ArrowRight" => Some(spec("ArrowRight", "ArrowRight", 39, 0, None, 0)),
        "ArrowDown" => Some(spec("ArrowDown", "ArrowDown", 40, 0, None, 0)),
        "Home" => Some(spec("Home", "Home", 36, 0, None, 0)),
        "End" => Some(spec("End", "End", 35, 0, None, 0)),
        "PageUp" => Some(spec("PageUp", "PageUp", 33, 0, None, 0)),
        "PageDown" => Some(spec("PageDown", "PageDown", 34, 0, None, 0)),
        "Insert" => Some(spec("Insert", "Insert", 45, 0, None, 0)),
        _ => None,
    };
    if named.is_some() {
        return named;
    }
    if let Some(num) = input.strip_prefix('F').and_then(|s| s.parse::<i32>().ok())
        && (1..=12).contains(&num)
        && input == format!("F{num}")
    {
        return Some(spec(input, input, 111 + num, 0, None, 0));
    }
    if let Some(rest) = input.strip_prefix("Key")
        && rest.len() == 1
        && rest.as_bytes()[0].is_ascii_uppercase()
    {
        let upper = rest.as_bytes()[0];
        let ch = if shift {
            upper as char
        } else {
            upper.to_ascii_lowercase() as char
        };
        let mut buf = [0u8; 4];
        let s = ch.encode_utf8(&mut buf);
        return Some(spec(s, input, i32::from(upper), 0, Some(s), 0));
    }
    if let Some(rest) = input.strip_prefix("Digit")
        && rest.len() == 1
        && rest.as_bytes()[0].is_ascii_digit()
    {
        let d = rest.as_bytes()[0] - b'0';
        let key_str = if shift { digit_shifted(d) } else { rest };
        return Some(spec(
            key_str,
            input,
            i32::from(b'0' + d),
            0,
            Some(key_str),
            0,
        ));
    }
    if let Some((key_str, kc)) = punct_by_code(input, shift) {
        return Some(spec(key_str, input, kc, 0, Some(key_str), 0));
    }
    let mut chars = input.chars();
    let ch = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    if ch.is_ascii_alphabetic() {
        let upper = ch.to_ascii_uppercase();
        let out = if shift && ch.is_ascii_lowercase() {
            upper
        } else {
            ch
        };
        let mut buf = [0u8; 4];
        let s = out.encode_utf8(&mut buf);
        return Some(KeySpec {
            key: s.to_owned(),
            code: format!("Key{upper}"),
            key_code: i32::from(upper as u8),
            location: 0,
            text: Some(s.to_owned()),
            modifier_bit: 0,
        });
    }
    if ch.is_ascii_digit() {
        let mut buf = [0u8; 4];
        let s = ch.encode_utf8(&mut buf);
        let out = if shift {
            digit_shifted(ch as u8 - b'0')
        } else {
            s
        };
        return Some(KeySpec {
            key: out.to_owned(),
            code: format!("Digit{ch}"),
            key_code: i32::from(ch as u8),
            location: 0,
            text: Some(out.to_owned()),
            modifier_bit: 0,
        });
    }
    if let Some((code, kc)) = ascii_punct_code(ch) {
        let mut buf = [0u8; 4];
        let s = ch.encode_utf8(&mut buf);
        return Some(spec(s, code, kc, 0, Some(s), 0));
    }
    let mut buf = [0u8; 4];
    let s = ch.encode_utf8(&mut buf);
    Some(spec(s, "", 0, 0, Some(s), 0))
}

/// Splits a Playwright-style chord such as `"Shift+KeyD"` or `"Control+Shift+a"`
/// into `(modifiers, main_key)`. Literal `"+"` and `"Shift++"` are supported.
pub fn parse_chord(input: &str) -> Option<(Vec<String>, String)> {
    if input.is_empty() {
        return None;
    }
    if input == "+" {
        return Some((Vec::new(), "+".to_owned()));
    }
    let mut parts = Vec::new();
    let mut current = String::new();
    for ch in input.chars() {
        if ch == '+' {
            if current.is_empty() {
                current.push('+');
            } else {
                parts.push(std::mem::take(&mut current));
            }
        } else {
            current.push(ch);
        }
    }
    if current.is_empty() {
        // Trailing '+' means literal '+' after modifier(s), e.g. "Shift++"
        parts.push("+".to_owned());
    } else {
        parts.push(current);
    }
    let main = parts.pop()?;
    if main.is_empty() {
        return None;
    }
    let _ = resolve_key(&main, false)?;
    for m in &parts {
        let spec = resolve_key(m, false)?;
        if spec.modifier_bit == 0 {
            return None;
        }
    }
    Some((parts, main))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_named_physical_and_unicode_keys() {
        let enter = resolve_key("Enter", false).unwrap();
        assert_eq!(
            (enter.key.as_str(), enter.code.as_str(), enter.key_code),
            ("Enter", "Enter", 13)
        );
        assert_eq!(enter.text.as_deref(), Some("\r"));

        let shift_d = resolve_key("KeyD", true).unwrap();
        assert_eq!(
            (
                shift_d.key.as_str(),
                shift_d.code.as_str(),
                shift_d.key_code
            ),
            ("D", "KeyD", 68)
        );
        assert_eq!(shift_d.text.as_deref(), Some("D"));

        let d = resolve_key("KeyD", false).unwrap();
        assert_eq!(
            (d.key.as_str(), d.code.as_str(), d.key_code),
            ("d", "KeyD", 68)
        );

        let c = resolve_key("c", false).unwrap();
        assert_eq!(
            (c.key.as_str(), c.code.as_str(), c.key_code),
            ("c", "KeyC", 67)
        );

        let space = resolve_key("Space", false).unwrap();
        assert_eq!(
            (space.key.as_str(), space.code.as_str(), space.key_code),
            (" ", "Space", 32)
        );
        assert_eq!(space.text.as_deref(), Some(" "));

        let cjk = resolve_key("中", false).unwrap();
        assert_eq!(
            (cjk.key.as_str(), cjk.code.as_str(), cjk.key_code),
            ("中", "", 0)
        );
        assert_eq!(cjk.text.as_deref(), Some("中"));

        assert_eq!(resolve_key("", false), None);
        assert_eq!(resolve_key("NotARealKey", false), None);
    }

    #[test]
    fn parses_chords_and_literal_plus() {
        assert_eq!(parse_chord("KeyA"), Some((vec![], "KeyA".into())));
        assert_eq!(
            parse_chord("Shift+KeyD"),
            Some((vec!["Shift".into()], "KeyD".into()))
        );
        assert_eq!(
            parse_chord("Control+Shift+a"),
            Some((vec!["Control".into(), "Shift".into()], "a".into()))
        );
        assert_eq!(parse_chord("+"), Some((vec![], "+".into())));
        assert_eq!(
            parse_chord("Shift++"),
            Some((vec!["Shift".into()], "+".into()))
        );
        assert_eq!(parse_chord("KeyA+KeyB"), None);
    }
}
