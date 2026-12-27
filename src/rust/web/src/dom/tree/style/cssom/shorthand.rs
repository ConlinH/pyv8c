//! Shorthand expansion, longhand ordering, and CSSOM value reconstruction.
use super::super::values;
use super::{
    Entry,
    properties::{border_style, group, normalize},
};
use cssparser::{ParseError, Parser, Token};

fn parts(input: &str) -> Option<Vec<&str>> {
    let mut result = Vec::new();
    let mut p = Parser::new(input);
    while !p.is_exhausted() {
        p.skip_whitespace();
        let start = p.position();
        match p.next().ok()? {
            Token::Function(_) | Token::ParenthesisBlock | Token::SquareBracketBlock => p
                .parse_nested_block(|i| i.expect_no_error_token().map_err(ParseError::<()>::from))
                .ok()?,
            Token::Semicolon | Token::Delim('!') | Token::CurlyBracketBlock => return None,
            token if token.is_parse_error() => return None,
            _ => {}
        }
        result.push(p.slice_from(start));
    }
    Some(result)
}
fn components<'a>(
    name: &str,
    value: &'a str,
    items: &[&'a str],
    count: usize,
) -> Option<Vec<&'a str>> {
    if matches!(value, "inherit" | "unset" | "initial" | "revert") || value.contains("var(") {
        return Some(vec![value; count]);
    }
    if count == 1 {
        return Some(vec![value]);
    }
    if count == 4 {
        return Some(match *items {
            [a] => vec![a; 4],
            [a, b] => vec![a, b, a, b],
            [a, b, c] => vec![a, b, c, b],
            [a, b, c, d] => vec![a, b, c, d],
            _ => return None,
        });
    }
    Some(match name {
        "background" => {
            let (image, color) = match *items {
                ["none"] => ("none", "transparent"),
                [image] if image.starts_with("url(") || image.contains("gradient(") => {
                    (image, "transparent")
                }
                [color] => ("none", color),
                _ => return None,
            };
            vec![
                image,
                "0%",
                "0%",
                "auto",
                "repeat",
                "scroll",
                "padding-box",
                "border-box",
                color,
            ]
        }
        "border-image" if value == "none" => vec!["none", "100%", "1", "0", "stretch"],
        "border-image" => return None,
        "grid-row" | "grid-column" => {
            let (start, end) = value.split_once('/').unwrap_or((value, "auto"));
            vec![start.trim(), end.trim()]
        }
        "flex" => match *items {
            ["auto"] => vec!["1", "1", "auto"],
            ["none"] => vec!["0", "0", "auto"],
            [a] if a.parse::<f32>().is_ok() => vec![a, "1", "0%"],
            [a] => vec!["1", "1", a],
            [a, b] if b.parse::<f32>().is_ok() => vec![a, b, "0%"],
            [a, b] => vec![a, "1", b],
            [a, b, c] => vec![a, b, c],
            _ => return None,
        },
        "flex-flow" => {
            let (mut dir, mut wrap) = ("row", "nowrap");
            for &item in items {
                if item.contains("wrap") {
                    wrap = item;
                } else {
                    dir = item;
                }
            }
            vec![dir, wrap]
        }
        "gap" | "overflow" => match *items {
            [a] => vec![a, a],
            [a, b] => vec![a, b],
            _ => return None,
        },
        _ => {
            let mut fields = [None; 3];
            for &item in items {
                let slot = if border_style(item) {
                    1
                } else if matches!(item, "thin" | "medium" | "thick")
                    || values::resolve_length(item, 100.0).is_some()
                {
                    0
                } else {
                    2
                };
                if fields[slot].replace(item).is_some() {
                    return None;
                }
            }
            let width = fields[0].unwrap_or("medium");
            let style = fields[1].unwrap_or("none");
            let color = fields[2].unwrap_or("currentcolor");
            if name == "border" {
                // The shorthand resets border-image as well as width/style/color.
                vec![
                    width, width, width, width, style, style, style, style, color, color, color,
                    color, "none", "100%", "1", "0", "stretch",
                ]
            } else {
                vec![width, style, color]
            }
        }
    })
}

pub(in crate::dom::tree::style) fn expand(
    name: &str,
    value: &str,
    important: bool,
) -> Option<Vec<Entry>> {
    if value.is_empty() && !name.starts_with("--") {
        return None;
    }
    let parts = parts(value)?;
    let group = group(name);
    let keys = group.unwrap_or(name).split_ascii_whitespace();
    let components = components(name, value, &parts, keys.clone().count())?;
    let pending = group.is_some() && value.contains("var(");
    keys.zip(components)
        .map(|(key, v)| {
            Some(Entry {
                name: key.into(),
                value: normalize(key, v)?,
                important,
                pending: pending.then(|| name.into()),
            })
        })
        .collect()
}

pub(super) fn join(name: &str, mut parts: Vec<&str>, compact_default_border: bool) -> String {
    if parts.is_empty() || parts.contains(&"") {
        return String::new();
    }
    if matches!(name, "grid-row" | "grid-column") {
        return if parts[1] == "auto" {
            parts[0].into()
        } else {
            parts.join(" / ")
        };
    }
    if parts.iter().all(|v| *v == parts[0]) && !matches!(name, "flex" | "flex-flow") {
        return parts[0].into();
    }
    if parts.len() == 4 && parts[1] == parts[3] {
        parts.pop();
        if parts[0] == parts[2] {
            parts.pop();
        }
    }
    if name == "border-image" {
        return if parts == ["none", "100%", "1", "0", "stretch"] {
            "none".into()
        } else {
            String::new()
        };
    }
    if name == "background" {
        if parts[1..8]
            != [
                "0%",
                "0%",
                "auto",
                "repeat",
                "scroll",
                "padding-box",
                "border-box",
            ]
        {
            return String::new();
        }
        return if matches!(parts[8], "transparent" | "rgba(0, 0, 0, 0)") {
            parts[0].into()
        } else if parts[0] == "none" {
            parts[8].into()
        } else {
            String::new()
        };
    }
    if name == "border" {
        if parts[12..] != ["none", "100%", "1", "0", "stretch"]
            || parts[..12]
                .chunks(4)
                .any(|sides| sides.iter().any(|side| *side != sides[0]))
        {
            return String::new();
        }
        // Chromium 154 serializes the all-default border as four shorthands.
        if !compact_default_border
            && parts[0] == "medium"
            && parts[4] == "none"
            && parts[8] == "currentcolor"
        {
            return String::new();
        }
        parts = vec![parts[0], parts[4], parts[8]];
    }
    let edge = matches!(
        name,
        "border" | "border-top" | "border-right" | "border-bottom" | "border-left"
    );
    if edge && parts.len() == 3 && parts[2] == "currentcolor" {
        parts.pop();
    }
    if edge && parts.len() >= 2 && parts[0] == "medium" && border_style(parts[1]) {
        parts.remove(0);
    }
    parts.join(" ")
}
