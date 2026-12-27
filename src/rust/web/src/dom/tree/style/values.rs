//! Length expressions retain their percentage term until the containing block is known.
use super::Viewport;
use cssparser::{ParseError, Parser, Token};

pub(super) fn px(v: f32) -> String {
    format!("{}px", number(v))
}

fn number(v: f32) -> f32 {
    (v * 10000.0).round() / 10000.0 + 0.0
}

pub(super) fn color(input: &str) -> Option<String> {
    rgba(input).map(serialize_color)
}

pub(in crate::dom::tree) fn rgba(input: &str) -> Option<[u8; 4]> {
    if input.eq_ignore_ascii_case("currentcolor") || input.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(csscolorparser::parse(input).ok()?.to_rgba8())
}

pub(in crate::dom::tree) fn serialize_color([r, g, b, a]: [u8; 4]) -> String {
    if a == 255 {
        return format!("rgb({r}, {g}, {b})");
    }
    let mut alpha = (f32::from(a) / 255.0 * 1000.0).round() / 1000.0;
    let percent = (alpha * 100.0).round() / 100.0;
    if (percent * 255.0).round() as u8 == a {
        alpha = percent;
    }
    format!("rgba({r}, {g}, {b}, {alpha})")
}

pub(super) struct Units {
    pub font: f32,
    pub root: f32,
    pub viewport: Viewport,
}

// Preserve relative units through specified-value serialization. CSS Values
// sorts percentages before dimensions, then dimensions by ASCII unit name.
const NAMES: [&str; 8] = ["%", "em", "px", "rem", "vh", "vmax", "vmin", "vw"];
#[derive(Clone, Copy, Default)]
pub(super) struct Length([f32; NAMES.len()]);
impl Length {
    pub(super) fn new(unit: &str, value: f32) -> Option<Self> {
        let (unit, factor) = match unit {
            "in" => ("px", 96.0),
            "pt" => ("px", 96.0 / 72.0),
            "pc" => ("px", 16.0),
            "cm" => ("px", 96.0 / 2.54),
            "mm" => ("px", 96.0 / 25.4),
            "q" => ("px", 96.0 / 101.6),
            _ => (unit, 1.0),
        };
        let mut length = Self::default();
        length.0[NAMES.iter().position(|&name| name == unit)?] = value * factor;
        Some(length)
    }
    fn parse(input: &str) -> Option<Self> {
        let mut parser = Parser::new(input);
        // Each nested calc() adds two expression frames on the owner stack.
        parser.set_nested_block_limit(24);
        let term = Term::atom(&mut parser).ok()?;
        parser.expect_exhausted().ok()?;
        match term {
            Term::Number(0.0) => Some(Self::default()),
            Term::Length(l) if l.0.iter().all(|n| n.is_finite()) => Some(l),
            _ => None,
        }
    }
    pub(super) fn evaluate(self, units: &Units) -> (f32, f32) {
        let [percent, em, px, rem, vh, vmax, vmin, vw] = self.0;
        let Viewport { width, height } = units.viewport;
        let relative =
            vh * height + vmax * width.max(height) + vmin * width.min(height) + vw * width;
        (
            em * units.font + px + rem * units.root + relative / 100.0,
            percent,
        )
    }
}

/// Simplify sums and products without consulting any element's font/viewport.
pub(super) fn specified_calc(input: &str) -> Option<String> {
    let length = Length::parse(input)?;
    let mut text = String::new();
    for (unit, n) in NAMES.into_iter().zip(length.0) {
        if n == 0.0 && !(unit == "%" && input.contains('%')) {
            continue;
        }
        if text.is_empty() {
            if n < 0.0 {
                text.push('-');
            }
        } else {
            text.push_str(if n < 0.0 { " - " } else { " + " });
        }
        text.push_str(&number(n.abs()).to_string());
        text.push_str(unit);
    }
    if text.is_empty() {
        text.push_str("0px");
    }
    Some(format!("calc({text})"))
}

#[derive(Clone, Copy)]
enum Term {
    Number(f32),
    Length(Length),
}
impl Term {
    fn scale(self, factor: f32) -> Self {
        match self {
            Self::Number(n) => Self::Number(n * factor),
            Self::Length(mut length) => {
                length.0.iter_mut().for_each(|n| *n *= factor);
                Self::Length(length)
            }
        }
    }
    fn combine(self, op: char, rhs: Self) -> Option<Self> {
        use Term::*;
        match (self, op, rhs) {
            (a, '-', b) => a.combine('+', b.scale(-1.0)),
            (Length(mut a), '+', Length(b)) => {
                for (n, m) in a.0.iter_mut().zip(b.0) {
                    *n += m;
                }
                Some(Length(a))
            }
            (Number(x), '+', Number(y)) => Some(Number(x + y)),
            (a, '*', Number(n)) | (Number(n), '*', a) => Some(a.scale(n)),
            (a, '/', Number(n)) if n != 0.0 => Some(a.scale(1.0 / n)),
            _ => None,
        }
    }
    fn atom(input: &mut Parser<'_>) -> Result<Term, ParseError<()>> {
        let error = ParseError::custom(());
        Ok(match input.next()? {
            Token::Number { value, .. } => Self::Number(*value),
            Token::Percentage { unit_value, .. } => {
                Self::Length(Length::new("%", *unit_value * 100.0).ok_or(error)?)
            }
            Token::Dimension { value, unit, .. } => {
                Self::Length(Length::new(&unit.to_ascii_lowercase(), *value).ok_or(error)?)
            }
            Token::Function(name) if name.eq_ignore_ascii_case("calc") => {
                input.parse_nested_block(|i| Self::expr(i, true))?
            }
            Token::ParenthesisBlock => input.parse_nested_block(|i| Self::expr(i, true))?,
            _ => return Err(error),
        })
    }
    fn expr(input: &mut Parser<'_>, sum: bool) -> Result<Term, ParseError<()>> {
        let mut lhs = if sum {
            Self::expr(input, false)?
        } else {
            Self::atom(input)?
        };
        while let Ok(op) = input.try_parse(|p| match p.next()? {
            Token::Delim(op) if (if sum { "+-" } else { "*/" }).contains(*op) => Ok(*op),
            _ => Err(ParseError::<()>::custom(())),
        }) {
            let rhs = if sum {
                Self::expr(input, false)?
            } else {
                Self::atom(input)?
            };
            lhs = lhs.combine(op, rhs).ok_or_else(|| ParseError::custom(()))?;
        }
        Ok(lhs)
    }
}
impl Units {
    pub(super) fn resolve(&self, input: &str, basis: f32) -> Option<f32> {
        let (x, p) = Length::parse(input)?.evaluate(self);
        Some(x + p / 100.0 * basis)
    }
    pub(super) fn compute(&self, input: &str) -> Option<String> {
        let (x, p) = Length::parse(input)?.evaluate(self);
        Some(if p == 0.0 && !input.contains('%') {
            px(x)
        } else if x == 0.0 {
            format!("{}%", number(p))
        } else {
            format!(
                "calc({}% {} {})",
                number(p),
                if x < 0.0 { '-' } else { '+' },
                px(x.abs())
            )
        })
    }
}

pub(super) fn resolve_length(input: &str, basis: f32) -> Option<f32> {
    Units {
        font: 16.0,
        root: 16.0,
        viewport: Viewport {
            width: 0.0,
            height: 0.0,
        },
    }
    .resolve(input, basis)
}
