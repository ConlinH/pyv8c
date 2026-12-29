//! Supported longhands, their initial values and specified-value validation.
use super::super::values;
use super::Properties;
use std::sync::LazyLock;

pub(in crate::dom::tree::style) static INITIAL: LazyLock<Properties> = LazyLock::new(|| {
    let mut result = Properties::new();
    for (names, value) in [
        ("display", "inline"),
        ("position", "static"),
        ("box-sizing", "content-box"),
        (
            "aspect-ratio width height min-width min-height top right bottom left z-index flex-basis align-self justify-self grid-auto-columns grid-auto-rows grid-column-start grid-column-end grid-row-start grid-row-end",
            "auto",
        ),
        (
            "max-width max-height float clear transform background-image grid-template-columns grid-template-rows",
            "none",
        ),
        (
            "margin-top margin-right margin-bottom margin-left padding-top padding-right padding-bottom padding-left border-top-left-radius border-top-right-radius border-bottom-right-radius border-bottom-left-radius",
            "0px",
        ),
        (
            "border-top-width border-right-width border-bottom-width border-left-width",
            "medium",
        ),
        (
            "border-top-style border-right-style border-bottom-style border-left-style",
            "none",
        ),
        (
            "border-top-color border-right-color border-bottom-color border-left-color",
            "currentcolor",
        ),
        ("overflow-x overflow-y visibility", "visible"),
        ("pointer-events", "auto"),
        ("opacity flex-shrink", "1"),
        ("flex-grow order", "0"),
        ("flex-direction grid-auto-flow", "row"),
        ("flex-wrap", "nowrap"),
        (
            "align-items align-content justify-content row-gap column-gap white-space line-height letter-spacing word-spacing font-style",
            "normal",
        ),
        ("background-position-x background-position-y", "0%"),
        ("background-size", "auto"),
        ("background-repeat", "repeat"),
        ("background-attachment", "scroll"),
        ("background-origin", "padding-box"),
        ("background-clip", "border-box"),
        ("border-image-source", "none"),
        ("border-image-slice", "100%"),
        ("border-image-width", "1"),
        ("border-image-outset", "0"),
        ("border-image-repeat", "stretch"),
        ("color", "rgb(0, 0, 0)"),
        ("background-color", "rgba(0, 0, 0, 0)"),
        ("font-family", "\"Times New Roman\""),
        ("font-size", "16px"),
        ("font-weight", "400"),
        ("text-align", "start"),
        ("direction", "ltr"),
        ("writing-mode", "horizontal-tb"),
        ("transform-origin", "50% 50%"),
    ] {
        for name in names.split_ascii_whitespace() {
            result.insert(name.into(), value.into());
        }
    }
    result
});
pub(super) const GROUPS: &[(&str, &str)] = &[
    (
        "margin",
        "margin-top margin-right margin-bottom margin-left",
    ),
    (
        "padding",
        "padding-top padding-right padding-bottom padding-left",
    ),
    ("inset", "top right bottom left"),
    (
        "border-radius",
        "border-top-left-radius border-top-right-radius border-bottom-right-radius border-bottom-left-radius",
    ),
    (
        "border",
        "border-top-width border-right-width border-bottom-width border-left-width border-top-style border-right-style border-bottom-style border-left-style border-top-color border-right-color border-bottom-color border-left-color border-image-source border-image-slice border-image-width border-image-outset border-image-repeat",
    ),
    (
        "border-width",
        "border-top-width border-right-width border-bottom-width border-left-width",
    ),
    (
        "border-style",
        "border-top-style border-right-style border-bottom-style border-left-style",
    ),
    (
        "border-color",
        "border-top-color border-right-color border-bottom-color border-left-color",
    ),
    (
        "border-top",
        "border-top-width border-top-style border-top-color",
    ),
    (
        "border-right",
        "border-right-width border-right-style border-right-color",
    ),
    (
        "border-bottom",
        "border-bottom-width border-bottom-style border-bottom-color",
    ),
    (
        "border-left",
        "border-left-width border-left-style border-left-color",
    ),
    ("gap", "row-gap column-gap"),
    ("overflow", "overflow-x overflow-y"),
    ("flex", "flex-grow flex-shrink flex-basis"),
    ("flex-flow", "flex-direction flex-wrap"),
    (
        "border-image",
        "border-image-source border-image-slice border-image-width border-image-outset border-image-repeat",
    ),
    (
        "background",
        "background-image background-position-x background-position-y background-size background-repeat background-attachment background-origin background-clip background-color",
    ),
    ("grid-row", "grid-row-start grid-row-end"),
    ("grid-column", "grid-column-start grid-column-end"),
];
pub(super) fn group(name: &str) -> Option<&'static str> {
    GROUPS.iter().find(|(k, _)| *k == name).map(|(_, v)| *v)
}
pub(super) fn border_style(value: &str) -> bool {
    matches!(
        value,
        "none"
            | "hidden"
            | "dotted"
            | "dashed"
            | "solid"
            | "double"
            | "groove"
            | "ridge"
            | "inset"
            | "outset"
    )
}
fn supported(name: &str) -> bool {
    INITIAL.contains_key(name) || group(name).is_some()
}
pub(super) fn css_name(name: &str) -> Option<String> {
    if name.starts_with("--") && name.len() > 2 && !name.contains(char::is_whitespace) {
        return Some(name.into());
    }
    let key = name.to_ascii_lowercase();
    supported(&key).then_some(key)
}

/// JS named access accepts camel case. cssFloat is a dedicated IDL accessor.
pub(in crate::dom::tree::style) fn property(name: &str) -> Option<String> {
    if name.contains('-') || !name.bytes().any(|b| b.is_ascii_uppercase()) {
        return supported(name).then(|| name.to_owned());
    }
    let mut key = String::new();
    for ch in name.chars() {
        if ch.is_ascii_uppercase() {
            key.push('-');
        }
        key.push(ch.to_ascii_lowercase());
    }
    supported(&key).then_some(key)
}
pub(in crate::dom::tree::style) fn names() -> Vec<String> {
    let mut names: Vec<_> = INITIAL
        .keys()
        .map(String::as_str)
        .chain(GROUPS.iter().map(|(key, _)| *key))
        .map(|key| {
            let mut upper = false;
            let mut name = String::new();
            for ch in key.chars() {
                if ch == '-' {
                    upper = true;
                    continue;
                }
                name.push(if upper { ch.to_ascii_uppercase() } else { ch });
                upper = false;
            }
            name
        })
        .collect();
    names.sort_unstable();
    names
}

pub(super) fn normalize(name: &str, value: &str) -> Option<String> {
    if name.starts_with("--") || value.contains("var(") {
        return Some(value.into());
    }
    if matches!(name, "font-family" | "transform" | "background-image") {
        return Some(value.into());
    }
    let v = value.to_ascii_lowercase();
    let s = v.as_str();
    if matches!(s, "initial" | "inherit" | "unset" | "revert") {
        return Some(v);
    }
    if name.ends_with("color") && s != "currentcolor" {
        let rgb = values::color(s)?;
        return Some(if s.starts_with('#') || s.contains('(') {
            rgb
        } else {
            v
        });
    }
    if name.starts_with("border-") && name.ends_with("-style") {
        return border_style(s).then_some(v);
    }
    if is_length(name) {
        let accepts_keyword = match s {
            "auto" => {
                name.starts_with("margin-")
                    || matches!(
                        name,
                        "top"
                            | "right"
                            | "bottom"
                            | "left"
                            | "width"
                            | "height"
                            | "min-width"
                            | "min-height"
                            | "flex-basis"
                    )
            }
            "normal" => matches!(
                name,
                "line-height" | "letter-spacing" | "word-spacing" | "row-gap" | "column-gap"
            ),
            "none" => matches!(name, "max-height" | "max-width"),
            "medium" if name == "font-size" => true,
            "thin" | "medium" | "thick" => name.starts_with("border-") && name.ends_with("-width"),
            "min-content" | "max-content" | "fit-content" => {
                name.ends_with("width") || name.ends_with("height") || name == "flex-basis"
            }
            "smaller" | "larger" | "small" | "large" => name == "font-size",
            _ => false,
        };
        if accepts_keyword {
            return Some(v);
        }
        if name == "line-height"
            && let Ok(factor) = s.parse::<f32>()
        {
            return (factor.is_finite() && factor >= 0.).then(|| factor.to_string());
        }
        if s.starts_with("calc(") {
            return values::specified_calc(s);
        }
        let length = values::resolve_length(s, 100.0)?;
        if length < 0.0
            && !name.starts_with("margin-")
            && !matches!(
                name,
                "top" | "right" | "bottom" | "left" | "word-spacing" | "letter-spacing"
            )
        {
            return None;
        }
        if s.parse::<f32>() == Ok(0.0) {
            return Some("0px".into());
        }
    }
    if name == "display"
        && !matches!(
            s,
            "none"
                | "block"
                | "inline"
                | "inline-block"
                | "flex"
                | "inline-flex"
                | "grid"
                | "inline-grid"
                | "contents"
                | "table"
                | "table-row"
                | "table-cell"
                | "list-item"
                | "flow-root"
        )
    {
        return None;
    }
    if name == "position" && !matches!(s, "static" | "relative" | "absolute" | "fixed" | "sticky") {
        return None;
    }
    if name == "writing-mode"
        && !matches!(
            s,
            "horizontal-tb" | "vertical-rl" | "vertical-lr" | "sideways-rl" | "sideways-lr"
        )
    {
        return None;
    }
    if name == "pointer-events"
        && !matches!(
            s,
            "auto"
                | "none"
                | "visiblepainted"
                | "visiblefill"
                | "visiblestroke"
                | "visible"
                | "painted"
                | "fill"
                | "stroke"
                | "all"
                | "bounding-box"
        )
    {
        return None;
    }
    if matches!(name, "opacity" | "flex-grow" | "flex-shrink") {
        let numeric = if name == "opacity" {
            s.strip_suffix('%').unwrap_or(s)
        } else {
            s
        };
        let n = numeric.parse::<f32>().ok()?;
        if !n.is_finite() || (name != "opacity" && n < 0.) {
            return None;
        }
        return Some(if numeric == s {
            n.to_string()
        } else {
            format!("{n}%")
        });
    }
    Some(v)
}
pub(in crate::dom::tree::style) fn is_length(name: &str) -> bool {
    if name == "border-image-width" {
        return false;
    }
    matches!(
        name,
        "top"
            | "right"
            | "bottom"
            | "left"
            | "height"
            | "width"
            | "font-size"
            | "line-height"
            | "flex-basis"
            | "word-spacing"
            | "letter-spacing"
    ) || name.starts_with("margin-")
        || name.starts_with("padding-")
        || name.ends_with("-height")
        || name.ends_with("-width")
        || name.ends_with("-radius")
        || name.ends_with("-gap")
}
