//! Translate computed longhands to the transient Taffy box model. Percentages
//! stay relative until layout. Mixed calc() lengths use the containing box.
use super::{Properties, prop, resolve_length};
use taffy::{GridAutoTracks, GridTemplateTracks, Overflow, Point, prelude::*};

fn overflow(value: &str) -> Overflow {
    if value == "auto" {
        Overflow::Hidden
    } else {
        value.parse().unwrap_or_default()
    }
}

// Grid's placement and track counts use 16-bit indices. Bound explicit
// expansion before handing a document-controlled repeat() to the solver.
const GRID_LIMIT: usize = 512;
fn tracks(value: &str) -> Vec<GridTemplateComponent<String>> {
    let Ok(list) = value.parse::<GridTemplateTracks<String, GridTemplateComponent<String>>>()
    else {
        return vec![];
    };
    let mut total = 0;
    for component in &list.tracks {
        total += match component {
            GridTemplateComponent::Single(_) => 1,
            GridTemplateComponent::Repeat(repeat) => match repeat.count {
                RepetitionCount::Count(n) if n > 0 => usize::from(n) * repeat.tracks.len(),
                _ => return vec![],
            },
        };
        if total > GRID_LIMIT {
            return vec![];
        }
    }
    list.tracks
}

fn placement(value: &str) -> GridPlacement {
    if let Some(span) = value.strip_prefix("span ") {
        if let Ok(n) = span.parse::<u16>()
            && (1..=GRID_LIMIT as u16).contains(&n)
        {
            return GridPlacement::Span(n);
        }
    } else if let Ok(n) = value.parse::<i16>()
        && n != 0
        && n.unsigned_abs() <= GRID_LIMIT as u16
    {
        return line(n);
    }
    GridPlacement::Auto
}

fn aspect_ratio(value: &str) -> Option<f32> {
    let (a, b) = value.split_once('/').unwrap_or((value, "1"));
    let ratio = a.trim().parse::<f32>().ok()? / b.trim().parse::<f32>().ok()?;
    (ratio.is_finite() && ratio > 0.).then_some(ratio)
}

pub(super) fn replaced(tag: &str) -> bool {
    matches!(tag, "iframe" | "img" | "canvas" | "video" | "svg")
}

pub(super) fn box_style(
    tag: &str,
    properties: &Properties,
    basis: Size<f32>,
    inline_flow: bool,
    inline_item: bool,
    root_element: bool,
) -> Style {
    let get = |key| prop(properties, key);
    let dim = |key, basis| {
        let value = get(key);
        value.parse().unwrap_or_else(|_| {
            resolve_length(value, basis).map_or_else(auto, |n| length(n.max(0.)))
        })
    };
    let len = |key, basis| {
        let value = get(key);
        value
            .parse()
            .unwrap_or_else(|_| length(resolve_length(value, basis).unwrap_or_default().max(0.)))
    };
    let len_auto = |key, basis| {
        let value = get(key);
        value
            .parse()
            .unwrap_or_else(|_| resolve_length(value, basis).map_or_else(auto, length))
    };
    let display = match get("display") {
        "flex" | "inline-flex" => Display::Flex,
        "grid" | "inline-grid" => Display::Grid,
        _ if inline_flow => Display::Flex,
        _ => Display::Block,
    };
    let absolute = matches!(get("position"), "absolute" | "fixed");
    let inline = inline_item && get("display") == "inline" && !replaced(tag);
    let size = |x, y| {
        if inline {
            auto()
        } else {
            Size {
                width: dim(x, basis.width),
                height: dim(y, basis.height),
            }
        }
    };
    let mut style = Style {
        display,
        item_is_replaced: replaced(tag),
        box_sizing: get("box-sizing").parse().unwrap_or(BoxSizing::ContentBox),
        direction: get("direction").parse().unwrap_or_default(),
        position: if absolute {
            Position::Absolute
        } else {
            Position::Relative
        },
        inset: if absolute || get("position") == "relative" {
            Rect {
                left: len_auto("left", basis.width),
                right: len_auto("right", basis.width),
                top: len_auto("top", basis.height),
                bottom: len_auto("bottom", basis.height),
            }
        } else {
            auto()
        },
        size: size("width", "height"),
        min_size: size("min-width", "min-height"),
        max_size: size("max-width", "max-height"),
        aspect_ratio: aspect_ratio(get("aspect-ratio")),
        margin: Rect {
            left: len_auto("margin-left", basis.width),
            right: len_auto("margin-right", basis.width),
            top: len_auto("margin-top", basis.width),
            bottom: len_auto("margin-bottom", basis.width),
        },
        padding: Rect {
            left: len("padding-left", basis.width),
            right: len("padding-right", basis.width),
            top: len("padding-top", basis.width),
            bottom: len("padding-bottom", basis.width),
        },
        border: Rect {
            left: len("border-left-width", basis.width),
            right: len("border-right-width", basis.width),
            top: len("border-top-width", basis.width),
            bottom: len("border-bottom-width", basis.width),
        },
        // The root's children cannot collapse margins out of the document.
        overflow: if root_element {
            Point {
                x: Overflow::Hidden,
                y: Overflow::Hidden,
            }
        } else {
            Point {
                x: overflow(get("overflow-x")),
                y: overflow(get("overflow-y")),
            }
        },
        flex_grow: get("flex-grow").parse().unwrap_or(0.),
        flex_shrink: if inline_item {
            0.
        } else {
            get("flex-shrink").parse().unwrap_or(1.)
        },
        flex_basis: dim("flex-basis", basis.width),
        align_self: get("align-self").parse().ok(),
        justify_self: get("justify-self").parse().ok(),
        grid_column: Line {
            start: placement(get("grid-column-start")),
            end: placement(get("grid-column-end")),
        },
        grid_row: Line {
            start: placement(get("grid-row-start")),
            end: placement(get("grid-row-end")),
        },
        ..Style::DEFAULT
    };
    if style.item_is_replaced && tag != "img" {
        if style.size.width.is_auto() {
            style.size.width = length(300.0_f32);
        }
        if style.size.height.is_auto() {
            style.size.height = length(150.0_f32);
        }
    }
    if inline_flow {
        // Taffy has no line box engine. Approximate a single inline run with
        // intrinsic measurements and wrapping without stretching items.
        style.flex_wrap = if get("white-space") == "nowrap" {
            FlexWrap::NoWrap
        } else {
            FlexWrap::Wrap
        };
        style.align_items = Some(AlignItems::BASELINE);
        style.align_content = Some(AlignContent::START);
        style.justify_content = get("text-align").parse().ok();
    } else if display != Display::Block {
        style.gap = Size {
            width: len("column-gap", basis.width),
            height: len("row-gap", basis.height),
        };
        style.align_items = get("align-items").parse().ok();
        style.justify_items = get("justify-items").parse().ok();
        style.align_content = get("align-content").parse().ok();
        style.justify_content = get("justify-content").parse().ok();
        if display == Display::Grid {
            style.grid_template_columns = tracks(get("grid-template-columns"));
            style.grid_template_rows = tracks(get("grid-template-rows"));
            style.grid_auto_columns = get("grid-auto-columns")
                .parse::<GridAutoTracks>()
                .unwrap_or_default()
                .0;
            style.grid_auto_rows = get("grid-auto-rows")
                .parse::<GridAutoTracks>()
                .unwrap_or_default()
                .0;
            style.grid_auto_flow = get("grid-auto-flow").parse().unwrap_or_default();
        } else {
            style.flex_direction = get("flex-direction").parse().unwrap_or_default();
            style.flex_wrap = get("flex-wrap").parse().unwrap_or_default();
        }
    }
    style
}

/// Approximate advances only. CSS line-height and wrapping participate in
/// intrinsic sizes; no font shaping or second persistent text tree is implied.
pub(super) struct Text {
    width: f32,
    min_width: f32,
    line_height: f32,
    wrap: bool,
}
impl Text {
    pub(super) fn new(text: &str, properties: &Properties) -> Option<Self> {
        let font = resolve_length(prop(properties, "font-size"), 16.).unwrap_or(16.);
        let advance = |c: char| if c.is_ascii() { font * 0.5 } else { font };
        let mut width = 0.0f32;
        let mut min_width = 0.0f32;
        let mut words = text.split_ascii_whitespace().peekable();
        words.peek()?;
        for word in words {
            let w = word.chars().map(advance).sum::<f32>();
            if width > 0. {
                width += font * 0.25;
            }
            width += w;
            min_width = min_width.max(w);
        }
        let line_height =
            resolve_length(prop(properties, "line-height"), font).unwrap_or((font * 1.15).round());
        let wrap = !matches!(prop(properties, "white-space"), "nowrap" | "pre");
        Some(Self {
            width,
            min_width,
            line_height,
            wrap,
        })
    }
    pub(super) fn measure(
        &self,
        known: Size<Option<f32>>,
        space: Size<AvailableSpace>,
    ) -> Size<f32> {
        let available = match space.width {
            AvailableSpace::Definite(v) if self.wrap => v.max(self.min_width),
            AvailableSpace::MinContent if self.wrap => self.min_width,
            _ => self.width,
        };
        let width = known.width.unwrap_or(self.width.min(available));
        let lines = if self.wrap && width > 0. {
            (self.width / width).ceil().max(1.)
        } else {
            1.
        };
        Size {
            width,
            height: known.height.unwrap_or(lines * self.line_height),
        }
    }
}
