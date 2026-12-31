//! Shared media query parsing for CSSOM views, the cascade and parser blockers.
//! A retained list keeps the parsed expression, not the frame's initial size.
use super::{
    NodeId, Tree, Viewport,
    values::{Length, Units},
};
use crate::runtime::environment::Environment;
use cssparser::{Delimiter, ParseError, Parser, Token};

#[derive(Clone, Copy, Default)]
pub(in crate::dom::tree) struct Device {
    width: f32,
    height: f32,
    scale: f32,
    color_bits: f32,
}

impl Tree {
    pub fn set_media_environment(&mut self, env: &Environment) {
        let number = |object, key| {
            env.value(object, key)
                .and_then(|v| v.as_f64())
                .unwrap_or_default() as f32
        };
        self.media = Device {
            width: number("Screen", "width"),
            height: number("Screen", "height"),
            scale: number("Window", "devicePixelRatio"),
            color_bits: (number("Screen", "colorDepth") / 3.).floor(),
        };
        for doc in self.documents.values_mut() {
            doc.style.invalidate();
        }
    }

    pub fn media_list_matches(&self, list: &MediaList, viewport: Viewport) -> bool {
        list.matches(viewport, self.media)
    }

    pub fn media_matches(&self, node: NodeId, viewport: Viewport) -> bool {
        self[node]
            .attr("media")
            .is_none_or(|source| MediaList::parse(source).matches(viewport, self.media))
    }
}

pub struct MediaList {
    pub(super) text: String,
    queries: Vec<(String, Condition)>,
}
impl MediaList {
    pub(super) fn parse(source: &str) -> Self {
        let mut input = Parser::new(source);
        input.set_nested_block_limit(16);
        let mut queries = vec![];
        let mut text = String::new();
        if !input.is_exhausted() {
            loop {
                let (query, test) = input
                    .parse_until_before(Delimiter::Comma, query)
                    .unwrap_or_else(|_| ("not all".into(), Condition::Type(false)));
                if !queries.is_empty() {
                    text.push_str(", ");
                }
                text.push_str(&query);
                queries.push((query, test));
                if input.expect_comma().is_err() {
                    break;
                }
            }
        }
        Self { text, queries }
    }

    pub fn text_str(&self) -> &str {
        &self.text
    }

    fn parse_single(medium: &str) -> Option<(String, Condition)> {
        let mut input = Parser::new(medium);
        input.set_nested_block_limit(16);
        if input.is_exhausted() {
            return None;
        }
        input.parse_entirely(query).ok()
    }

    pub(super) fn rebuild_text(&mut self) {
        self.text = self
            .queries
            .iter()
            .map(|(q, _)| q.as_str())
            .collect::<Vec<_>>()
            .join(", ");
    }

    pub(super) fn media_text(&self) -> String {
        self.text.clone()
    }

    pub(super) fn len(&self) -> usize {
        self.queries.len()
    }

    pub(super) fn item(&self, index: usize) -> Option<&str> {
        self.queries.get(index).map(|(q, _)| q.as_str())
    }

    pub(super) fn set_text(&mut self, source: &str) {
        *self = Self::parse(source);
    }

    pub(super) fn append_medium(&mut self, medium: &str) -> bool {
        let Some((q, cond)) = Self::parse_single(medium) else {
            return false;
        };
        if self.queries.iter().any(|(existing, _)| existing == &q) {
            return false;
        }
        self.queries.push((q, cond));
        self.rebuild_text();
        true
    }

    pub(super) fn delete_medium(&mut self, medium: &str) -> bool {
        let Some((q, _)) = Self::parse_single(medium) else {
            return false;
        };
        let before = self.queries.len();
        self.queries.retain(|(existing, _)| existing != &q);
        if self.queries.len() != before {
            self.rebuild_text();
            true
        } else {
            false
        }
    }

    pub(super) fn matches(&self, viewport: Viewport, device: Device) -> bool {
        self.queries.is_empty()
            || self
                .queries
                .iter()
                .any(|(_, q)| q.evaluate(viewport, device) == Some(true))
    }
}

enum Condition {
    Type(bool),
    Unknown,
    Not(Box<Self>),
    Group { all: bool, items: Vec<Self> },
    Feature(String, Compare, Value),
}
impl Condition {
    // Unknown operands must not turn into a positive match when negated.
    fn evaluate(&self, v: Viewport, d: Device) -> Option<bool> {
        match self {
            Self::Type(value) => Some(*value),
            Self::Unknown => None,
            Self::Not(inner) => Some(!inner.evaluate(v, d)?),
            Self::Group { all, items } => {
                let mut result = Some(*all);
                for item in items {
                    match item.evaluate(v, d) {
                        Some(value) if value != *all => return Some(value),
                        None => result = None,
                        _ => (),
                    }
                }
                result
            }
            Self::Feature(name, op, value) => {
                let actual = match name.as_str() {
                    "orientation" => {
                        return match value {
                            Value::Keyword(word) if word == "landscape" => Some(v.width > v.height),
                            Value::Keyword(word) if word == "portrait" => Some(v.height >= v.width),
                            Value::Present => Some(true),
                            _ => None,
                        };
                    }
                    "width" => v.width,
                    "height" => v.height,
                    "device-width" => d.width,
                    "device-height" => d.height,
                    "aspect-ratio" => v.width / v.height,
                    "device-aspect-ratio" => d.width / d.height,
                    "resolution" | "-webkit-device-pixel-ratio" => d.scale,
                    "color" => d.color_bits,
                    _ => return None,
                };
                let expected = match (name.as_str(), value) {
                    (_, Value::Present) => return Some(actual != 0.),
                    (
                        "width" | "height" | "device-width" | "device-height",
                        Value::Dimension(length),
                    ) => {
                        length
                            .evaluate(&Units {
                                viewport: v,
                                font: 16.,
                                root: 16.,
                            })
                            .0
                    }
                    ("resolution", Value::Resolution(scale)) => *scale,
                    ("aspect-ratio" | "device-aspect-ratio", Value::Ratio(ratio)) => *ratio,
                    (
                        "color"
                        | "-webkit-device-pixel-ratio"
                        | "aspect-ratio"
                        | "device-aspect-ratio",
                        Value::Number(n),
                    ) => *n,
                    (_, Value::Number(0.)) if name != "resolution" => 0.,
                    _ => return None,
                };
                Some(match op {
                    Compare::Lt => actual < expected,
                    Compare::Le => actual <= expected,
                    Compare::Eq => actual == expected,
                    Compare::Ge => actual >= expected,
                    Compare::Gt => actual > expected,
                })
            }
        }
    }
}

type Parsed<T> = Result<T, ParseError<()>>;
fn invalid() -> ParseError<()> {
    ParseError::custom(())
}

fn eat(p: &mut Parser<'_>, keyword: &str) -> bool {
    p.try_parse(|i| i.expect_ident_matching(keyword)).is_ok()
}

fn query(p: &mut Parser<'_>) -> Parsed<(String, Condition)> {
    let prefix = if eat(p, "not") {
        "not "
    } else if eat(p, "only") {
        "only "
    } else {
        ""
    };
    let (text, test) = if let Ok(t) = p.try_parse(|i| i.expect_ident_cloned()) {
        let name = t.to_ascii_lowercase();
        if matches!(name.as_str(), "and" | "or" | "only" | "not") {
            return Err(invalid());
        }
        let kind = Condition::Type(matches!(name.as_str(), "all" | "screen"));
        if p.is_exhausted() {
            (name, kind)
        } else {
            p.expect_ident_matching("and")?;
            let (terms, group) = condition(p, false)?;
            if name == "all" && prefix.is_empty() {
                return Ok((terms, group));
            }
            (
                format!("{name} and {terms}"),
                Condition::Group {
                    all: true,
                    items: vec![kind, group],
                },
            )
        }
    } else if prefix == "only " {
        return Err(invalid());
    } else if prefix == "not " {
        atom(p)?
    } else {
        return condition(p, true);
    };
    let test = if prefix == "not " {
        Condition::Not(Box::new(test))
    } else {
        test
    };
    Ok((format!("{prefix}{text}"), test))
}

fn condition(p: &mut Parser<'_>, allow_or: bool) -> Parsed<(String, Condition)> {
    let negate = eat(p, "not");
    let (mut text, first) = atom(p)?;
    if negate {
        return Ok((format!("not {text}"), Condition::Not(Box::new(first))));
    }
    if p.is_exhausted() {
        return Ok((text, first));
    }
    let op = p.expect_ident()?.to_ascii_lowercase();
    if op != "and" && !(allow_or && op == "or") {
        return Err(invalid());
    }
    let mut items = vec![first];
    loop {
        let (term, expr) = atom(p)?;
        text.push_str(if op == "and" { " and " } else { " or " });
        text.push_str(&term);
        items.push(expr);
        if !eat(p, &op) {
            break;
        }
    }
    Ok((
        text,
        Condition::Group {
            all: op == "and",
            items,
        },
    ))
}

fn atom(p: &mut Parser<'_>) -> Parsed<(String, Condition)> {
    p.expect_parenthesis_block()?;
    let (text, expr) = p.parse_nested_block(|i| -> Parsed<_> {
        if let Ok(item) = i.try_parse(|p| p.parse_entirely(feature)) {
            return Ok(item);
        }
        let start = i.position();
        if let Ok(item) = i.try_parse(|p| p.parse_entirely(|p| condition(p, true))) {
            return Ok(item);
        }
        i.expect_no_error_token()?;
        Ok((i.slice_from(start).trim().to_owned(), Condition::Unknown))
    })?;
    Ok((format!("({text})"), expr))
}
#[derive(Clone, Copy)]
enum Compare {
    Lt,
    Le,
    Eq,
    Ge,
    Gt,
}
impl Compare {
    fn parse(input: &mut Parser<'_>) -> Parsed<(&'static str, Self)> {
        Ok(match *input.next()? {
            Token::Delim('=') => ("=", Self::Eq),
            Token::Delim('<') => {
                if input.try_parse(|p| p.expect_delim('=')).is_ok() {
                    ("<=", Self::Le)
                } else {
                    ("<", Self::Lt)
                }
            }
            Token::Delim('>') => {
                if input.try_parse(|p| p.expect_delim('=')).is_ok() {
                    (">=", Self::Ge)
                } else {
                    (">", Self::Gt)
                }
            }
            _ => return Err(invalid()),
        })
    }
    fn reverse(self) -> Self {
        match self {
            Self::Lt => Self::Gt,
            Self::Le => Self::Ge,
            Self::Eq => Self::Eq,
            Self::Ge => Self::Le,
            Self::Gt => Self::Lt,
        }
    }
}

enum Value {
    Present,
    Number(f32),
    Dimension(Length),
    Resolution(f32),
    Ratio(f32),
    Keyword(String),
}
fn operand(p: &mut Parser<'_>) -> Parsed<(String, Value)> {
    Ok(match *p.next()? {
        Token::Dimension {
            value, ref unit, ..
        } if value.is_finite() => {
            let unit = unit.to_ascii_lowercase();
            let text = format!("{value}{unit}");
            let arg = match unit.as_str() {
                "dppx" | "x" => Value::Resolution(value),
                "dpi" => Value::Resolution(value / 96.),
                "dpcm" => Value::Resolution(value * 2.54 / 96.),
                _ => Value::Dimension(Length::new(&unit, value).ok_or_else(invalid)?),
            };
            (text, arg)
        }
        Token::Number { value, .. } if value.is_finite() => {
            if p.try_parse(|i| i.expect_delim('/')).is_ok() {
                let denominator = p.expect_number()?;
                (
                    format!("{value} / {denominator}"),
                    Value::Ratio(value / denominator),
                )
            } else {
                (value.to_string(), Value::Number(value))
            }
        }
        Token::Ident(ref word) => {
            let word = word.to_ascii_lowercase();
            (word.clone(), Value::Keyword(word))
        }
        _ => return Err(invalid()),
    })
}

fn feature(p: &mut Parser<'_>) -> Parsed<(String, Condition)> {
    if let Ok(name) = p.try_parse(|i| i.expect_ident_cloned()) {
        let name = name.to_ascii_lowercase();
        if p.is_exhausted() {
            return Ok((
                name.clone(),
                Condition::Feature(name, Compare::Eq, Value::Present),
            ));
        }
        if p.try_parse(|i| i.expect_colon()).is_ok() {
            let (text, value) = operand(p)?;
            let (key, op) = match name.as_str() {
                "-webkit-min-device-pixel-ratio" => ("-webkit-device-pixel-ratio", Compare::Ge),
                "-webkit-max-device-pixel-ratio" => ("-webkit-device-pixel-ratio", Compare::Le),
                k if k.starts_with("min-") => (&k[4..], Compare::Ge),
                k if k.starts_with("max-") => (&k[4..], Compare::Le),
                key => (key, Compare::Eq),
            };
            if key == "orientation" && key != name {
                return Err(invalid());
            }
            return Ok((
                format!("{name}: {text}"),
                Condition::Feature(key.into(), op, value),
            ));
        }
        if name == "orientation" {
            return Err(invalid());
        }
        let (op, cmp) = Compare::parse(p)?;
        let (text, value) = operand(p)?;
        return Ok((
            format!("{name} {op} {text}"),
            Condition::Feature(name, cmp, value),
        ));
    }
    let (left, low) = operand(p)?;
    let (op, cmp) = Compare::parse(p)?;
    let name = p.expect_ident()?.to_ascii_lowercase();
    if name == "orientation" {
        return Err(invalid());
    }
    let text = format!("{left} {op} {name}");
    let lower = Condition::Feature(name.clone(), cmp.reverse(), low);
    if p.is_exhausted() {
        return Ok((text, lower));
    }
    let (op2, cmp2) = Compare::parse(p)?;
    if op == "=" || op.as_bytes()[0] != op2.as_bytes()[0] {
        return Err(invalid());
    }
    let (right, high) = operand(p)?;
    Ok((
        format!("{text} {op2} {right}"),
        Condition::Group {
            all: true,
            items: vec![lower, Condition::Feature(name, cmp2, high)],
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_list_follows_frame_size_and_keeps_device_dimensions() {
        let list = MediaList::parse(
            "PRINT, screen and (20em <= width < 600px) and (min-resolution:192dpi)",
        );
        assert_eq!(
            list.text,
            "print, screen and (20em <= width < 600px) and (min-resolution: 192dpi)"
        );
        let device = Device {
            width: 1280.,
            height: 720.,
            scale: 2.,
            color_bits: 8.,
        };
        let frame = |width| Viewport {
            width,
            height: 400.,
        };
        assert!(list.matches(frame(320.), device));
        assert!(!list.matches(frame(600.), device));
        assert!(!list.matches(
            frame(480.),
            Device {
                scale: 1.,
                ..device
            }
        ));
        let list = MediaList::parse("(orientation:portrait) and (device-width:1280px)");
        assert!(list.matches(frame(400.), device));
        assert!(!list.matches(frame(420.), device));
        assert!(!MediaList::parse("not (unsupported)").matches(frame(420.), device));
    }

    #[test]
    fn media_list_mutation_and_at_media_cascade() {
        let mut ml = MediaList::parse("screen, print");
        assert_eq!(ml.len(), 2);
        assert_eq!(ml.item(0), Some("screen"));
        assert!(!ml.append_medium("print"));
        assert!(ml.append_medium("(min-width: 100px)"));
        assert_eq!(ml.media_text(), "screen, print, (min-width: 100px)");
        assert!(ml.delete_medium("screen"));
        assert!(!ml.delete_medium("nonexistent"));
        assert_eq!(ml.media_text(), "print, (min-width: 100px)");
        ml.set_text("");
        assert_eq!(ml.len(), 0);
        assert_eq!(ml.media_text(), "");

        use crate::dom::tree::{
            DomRules,
            style::{cssom, sheet::Rule},
        };
        let parsed = cssom::sheet(
            "@media screen and (min-width: 100px) { @media (max-width: 400px) { #m { color: red; } } } @media screen { }",
        );
        assert_eq!(parsed.len(), 2);
        let rules = DomRules::for_chromium("154.0.8030.0");
        let r0 = Rule::from_parsed(parsed.into_iter().next().unwrap(), None);
        assert_eq!(r0.rule_type(), 4);
        assert_eq!(
            r0.text(rules),
            "@media screen and (min-width: 100px) {\n  @media (max-width: 400px) {\n  #m { color: red; }\n}\n}"
        );
        let inner = r0.child_item(0).unwrap();
        assert_eq!(inner.parent_rule().unwrap().id(), r0.id());
        let leaf = inner.child_item(0).unwrap();
        assert_eq!(leaf.parent_rule().unwrap().id(), inner.id());

        let device = Device::default();
        let mut out_match = Vec::new();
        r0.collect_matching(
            Viewport {
                width: 200.,
                height: 200.,
            },
            device,
            &mut out_match,
        );
        assert_eq!(out_match.len(), 1);
        let mut out_wide = Vec::new();
        r0.collect_matching(
            Viewport {
                width: 600.,
                height: 200.,
            },
            device,
            &mut out_wide,
        );
        assert!(out_wide.is_empty());

        let parsed2 = cssom::sheet("@media screen { }");
        let r1 = Rule::from_parsed(parsed2.into_iter().next().unwrap(), None);
        assert_eq!(r1.text(rules), "@media screen {\n}");
    }
}
