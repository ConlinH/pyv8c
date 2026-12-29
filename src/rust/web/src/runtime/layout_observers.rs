//! Pure geometry and state algorithms for ResizeObserver and IntersectionObserver.
use crate::dom::tree::NodeId;
use crate::dom::tree::style::Geometry;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResizeBox {
    BorderBox,
    ContentBox,
    DevicePixelContentBox,
}

impl ResizeBox {
    pub fn from_enum_index(index: u64) -> Option<Self> {
        match index {
            0 => Some(Self::BorderBox),
            1 => Some(Self::ContentBox),
            2 => Some(Self::DevicePixelContentBox),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BoxSize {
    pub inline_size: f64,
    pub block_size: f64,
}

impl BoxSize {
    pub const ZERO: Self = Self {
        inline_size: 0.0,
        block_size: 0.0,
    };
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResizeSnapshot {
    pub content_rect: [f64; 4],
    pub content_box: BoxSize,
    pub border_box: BoxSize,
    pub device_pixel_content_box: BoxSize,
}

impl ResizeSnapshot {
    pub const ZERO: Self = Self {
        content_rect: [0.0; 4],
        content_box: BoxSize::ZERO,
        border_box: BoxSize::ZERO,
        device_pixel_content_box: BoxSize::ZERO,
    };

    pub fn compute(geom: Option<Geometry>, dpr: f64) -> Self {
        let Some(g) = geom else {
            return Self::ZERO;
        };
        let scale = if dpr.is_finite() && dpr > 0.0 {
            dpr
        } else {
            1.0
        };
        let cw = f64::from(g.content_width.max(0.0));
        let ch = f64::from(g.content_height.max(0.0));
        let bw = f64::from(g.border_width.max(0.0));
        let bh = f64::from(g.border_height.max(0.0));
        let (content_box, border_box) = if g.vertical_writing_mode {
            (
                BoxSize {
                    inline_size: ch,
                    block_size: cw,
                },
                BoxSize {
                    inline_size: bh,
                    block_size: bw,
                },
            )
        } else {
            (
                BoxSize {
                    inline_size: cw,
                    block_size: ch,
                },
                BoxSize {
                    inline_size: bw,
                    block_size: bh,
                },
            )
        };
        let device_pixel_content_box = BoxSize {
            inline_size: (content_box.inline_size * scale).round(),
            block_size: (content_box.block_size * scale).round(),
        };
        Self {
            content_rect: [
                f64::from(g.padding_left.max(0.0)),
                f64::from(g.padding_top.max(0.0)),
                cw,
                ch,
            ],
            content_box,
            border_box,
            device_pixel_content_box,
        }
    }

    pub fn size_for(self, observed_box: ResizeBox) -> BoxSize {
        match observed_box {
            ResizeBox::ContentBox => self.content_box,
            ResizeBox::BorderBox => self.border_box,
            ResizeBox::DevicePixelContentBox => self.device_pixel_content_box,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ResizeObservation {
    pub target: NodeId,
    pub observed_box: ResizeBox,
    pub last_reported: Option<BoxSize>,
}

impl ResizeObservation {
    pub fn is_active(&self, current: ResizeSnapshot) -> bool {
        let size = current.size_for(self.observed_box);
        self.last_reported != Some(size)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MarginUnit {
    Px(f64),
    Percent(f64),
}

impl MarginUnit {
    fn resolve(self, reference: f64) -> f64 {
        match self {
            Self::Px(v) => v,
            Self::Percent(p) => reference * p / 100.0,
        }
    }

    fn format(self) -> String {
        match self {
            Self::Px(v) => format!("{}px", if v == 0.0 { 0.0 } else { v }),
            Self::Percent(p) => format!("{}%", if p == 0.0 { 0.0 } else { p }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MarginBox(pub [MarginUnit; 4]); // top, right, bottom, left

impl Default for MarginBox {
    fn default() -> Self {
        Self([MarginUnit::Px(0.0); 4])
    }
}

impl MarginBox {
    pub fn serialize(&self) -> String {
        let [t, r, b, l] = self.0;
        format!(
            "{} {} {} {}",
            t.format(),
            r.format(),
            b.format(),
            l.format()
        )
    }
}

pub fn parse_margin(input: &str) -> Result<MarginBox, &'static str> {
    let tokens: Vec<&str> = input.split_ascii_whitespace().collect();
    if tokens.is_empty() {
        return Ok(MarginBox::default());
    }
    if tokens.len() > 4 {
        return Err("Extra text found at the end of rootMargin.");
    }
    let mut parsed = Vec::with_capacity(tokens.len());
    for token in tokens {
        let (num_str, unit) = if let Some(prefix) = token
            .len()
            .checked_sub(2)
            .filter(|&i| token.is_char_boundary(i) && token[i..].eq_ignore_ascii_case("px"))
            .map(|i| &token[..i])
        {
            (prefix, true)
        } else if let Some(prefix) = token.strip_suffix('%') {
            (prefix, false)
        } else {
            return Err("rootMargin must be specified in pixels or percent.");
        };
        if num_str.is_empty() {
            return Err("rootMargin must be specified in pixels or percent.");
        }
        let val = num_str
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .ok_or("rootMargin must be specified in pixels or percent.")?;
        if unit {
            let truncated = val.trunc();
            parsed.push(MarginUnit::Px(if truncated == 0.0 {
                0.0
            } else {
                truncated
            }));
        } else {
            parsed.push(MarginUnit::Percent(if val == 0.0 { 0.0 } else { val }));
        }
    }
    let [t, r, b, l] = match parsed.as_slice() {
        [a] => [*a, *a, *a, *a],
        [a, b] => [*a, *b, *a, *b],
        [a, b, c] => [*a, *b, *c, *b],
        [a, b, c, d] => [*a, *b, *c, *d],
        _ => unreachable!(),
    };
    Ok(MarginBox([t, r, b, l]))
}

pub fn parse_thresholds(values: &[f64]) -> Result<Vec<f32>, &'static str> {
    if values.is_empty() {
        return Ok(vec![0.0]);
    }
    let mut out = Vec::with_capacity(values.len());
    for &v in values {
        if !v.is_finite() || !(0.0..=1.0).contains(&v) {
            return Err("Threshold values must be numbers between 0 and 1");
        }
        out.push(v as f32);
    }
    out.sort_by(|a, b| a.total_cmp(b));
    Ok(out)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RectBox {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

impl RectBox {
    pub const ZERO: Self = Self {
        left: 0.0,
        top: 0.0,
        right: 0.0,
        bottom: 0.0,
    };

    pub fn from_xywh(x: f64, y: f64, width: f64, height: f64) -> Self {
        let w = width.max(0.0);
        let h = height.max(0.0);
        Self {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        }
    }

    pub fn width(self) -> f64 {
        (self.right - self.left).max(0.0)
    }

    pub fn height(self) -> f64 {
        (self.bottom - self.top).max(0.0)
    }

    pub fn to_xywh(self) -> [f64; 4] {
        [self.left, self.top, self.width(), self.height()]
    }

    pub fn expand(self, margin: &MarginBox) -> Self {
        let w = self.width();
        let h = self.height();
        let [mt, mr, mb, ml] = margin.0;
        Self {
            top: self.top - mt.resolve(h),
            right: self.right + mr.resolve(w),
            bottom: self.bottom + mb.resolve(h),
            left: self.left - ml.resolve(w),
        }
    }

    pub fn intersect_inclusive(self, clip: Self) -> Option<Self> {
        if self.left <= clip.right
            && self.right >= clip.left
            && self.top <= clip.bottom
            && self.bottom >= clip.top
        {
            Some(Self {
                left: self.left.max(clip.left),
                top: self.top.max(clip.top),
                right: self.right.min(clip.right),
                bottom: self.bottom.min(clip.bottom),
            })
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IntersectionSnapshot {
    pub time: f64,
    pub root_bounds: Option<[f64; 4]>,
    pub bounding_client_rect: [f64; 4],
    pub intersection_rect: [f64; 4],
    pub is_intersecting: bool,
    pub is_visible: bool,
    pub intersection_ratio: f64,
    pub threshold_index: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IntersectionState {
    pub is_intersecting: bool,
    pub threshold_index: usize,
}

pub struct IntersectionInput<'a> {
    pub time: f64,
    pub root_bounds_base: Option<RectBox>,
    pub root_is_scroll_or_viewport: bool,
    pub root_margin: &'a MarginBox,
    pub scroll_margin: &'a MarginBox,
    pub thresholds: &'a [f32],
    pub track_visibility: bool,
    pub target_connected_in_root: bool,
    pub target_rect: Option<RectBox>,
    pub scroll_clips: &'a [RectBox],
    pub target_visible: bool,
}

pub fn compute_intersection(input: IntersectionInput<'_>) -> IntersectionSnapshot {
    let root_bounds_rect = input
        .root_bounds_base
        .map(|base| base.expand(input.root_margin));
    let root_bounds = root_bounds_rect.map(RectBox::to_xywh);
    let bcr = input.target_rect.unwrap_or(RectBox::ZERO);
    let bounding_client_rect = bcr.to_xywh();

    let Some(target_rect) = input.target_rect.filter(|_| input.target_connected_in_root) else {
        return IntersectionSnapshot {
            time: input.time,
            root_bounds,
            bounding_client_rect,
            intersection_rect: [0.0; 4],
            is_intersecting: false,
            is_visible: false,
            intersection_ratio: 0.0,
            threshold_index: 0,
        };
    };

    let mut current = Some(target_rect);
    for &clip in input.scroll_clips {
        current =
            current.and_then(|rect| rect.intersect_inclusive(clip.expand(input.scroll_margin)));
    }
    if let Some(rb) = root_bounds_rect {
        let final_clip = if input.root_is_scroll_or_viewport {
            rb.expand(input.scroll_margin)
        } else {
            rb
        };
        current = current.and_then(|rect| rect.intersect_inclusive(final_clip));
    }

    let Some(inter) = current else {
        return IntersectionSnapshot {
            time: input.time,
            root_bounds,
            bounding_client_rect,
            intersection_rect: [0.0; 4],
            is_intersecting: false,
            is_visible: false,
            intersection_ratio: 0.0,
            threshold_index: 0,
        };
    };

    let target_area = target_rect.width() * target_rect.height();
    let ratio = if target_area == 0.0 {
        1.0
    } else {
        let inter_area = inter.width() * inter.height();
        ((inter_area / target_area).clamp(0.0, 1.0) as f32) as f64
    };
    let threshold_index = input
        .thresholds
        .iter()
        .take_while(|&&t| f64::from(t) <= ratio)
        .count();

    IntersectionSnapshot {
        time: input.time,
        root_bounds,
        bounding_client_rect,
        intersection_rect: inter.to_xywh(),
        is_intersecting: true,
        is_visible: input.track_visibility && input.target_visible,
        intersection_ratio: ratio,
        threshold_index,
    }
}

pub fn should_notify_intersection(
    prev: Option<IntersectionState>,
    next: &IntersectionSnapshot,
) -> bool {
    match prev {
        None => true,
        Some(old) => {
            old.is_intersecting != next.is_intersecting
                || old.threshold_index != next.threshold_index
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_serialize_margins_matches_chrome() {
        assert_eq!(parse_margin("").unwrap().serialize(), "0px 0px 0px 0px");
        assert_eq!(
            parse_margin("10px").unwrap().serialize(),
            "10px 10px 10px 10px"
        );
        assert_eq!(
            parse_margin("  10px   20%  ").unwrap().serialize(),
            "10px 20% 10px 20%"
        );
        assert_eq!(
            parse_margin("10px 20px 30px").unwrap().serialize(),
            "10px 20px 30px 20px"
        );
        assert_eq!(
            parse_margin("-10px 20.5px -0px -5%").unwrap().serialize(),
            "-10px 20px 0px -5%"
        );
        assert_eq!(
            parse_margin("10.25%").unwrap().serialize(),
            "10.25% 10.25% 10.25% 10.25%"
        );
        assert!(parse_margin("0").is_err());
        assert!(parse_margin("10em").is_err());
        assert!(parse_margin("1px 2px 3px 4px 5px").is_err());
    }

    #[test]
    fn parse_thresholds_validates_and_sorts() {
        assert_eq!(parse_thresholds(&[]).unwrap(), vec![0.0]);
        assert_eq!(
            parse_thresholds(&[0.8, 0.2, 0.5, 0.2]).unwrap(),
            vec![0.2_f32, 0.2_f32, 0.5_f32, 0.8_f32]
        );
        assert!(parse_thresholds(&[-0.1]).is_err());
        assert!(parse_thresholds(&[1.1]).is_err());
        assert!(parse_thresholds(&[f64::NAN]).is_err());
    }

    #[test]
    fn intersection_clipping_scroll_margin_zero_area_and_thresholds() {
        let base = Some(RectBox::from_xywh(0.0, 0.0, 100.0, 100.0));
        let root_margin = MarginBox::default();
        let scroll_margin = parse_margin("30px").unwrap();
        let thresholds = parse_thresholds(&[0.0, 0.5, 1.0]).unwrap();

        // Zero-area target inside root reports intersecting with ratio 1.0.
        let zero = compute_intersection(IntersectionInput {
            time: 1.0,
            root_bounds_base: base,
            root_is_scroll_or_viewport: true,
            root_margin: &root_margin,
            scroll_margin: &MarginBox::default(),
            thresholds: &[0.0],
            track_visibility: false,
            target_connected_in_root: true,
            target_rect: Some(RectBox::from_xywh(0.0, 50.0, 0.0, 0.0)),
            scroll_clips: &[],
            target_visible: true,
        });
        assert!(zero.is_intersecting);
        assert_eq!(zero.intersection_ratio, 1.0);
        assert!(should_notify_intersection(None, &zero));

        // Target below root becomes intersecting with scrollMargin=30px, while rootBounds stays unexpanded.
        let sm = compute_intersection(IntersectionInput {
            time: 2.0,
            root_bounds_base: base,
            root_is_scroll_or_viewport: true,
            root_margin: &root_margin,
            scroll_margin: &scroll_margin,
            thresholds: &thresholds,
            track_visibility: false,
            target_connected_in_root: true,
            target_rect: Some(RectBox::from_xywh(0.0, 120.0, 50.0, 50.0)),
            scroll_clips: &[],
            target_visible: true,
        });
        assert!(sm.is_intersecting);
        assert_eq!(sm.root_bounds, Some([0.0, 0.0, 100.0, 100.0]));
        assert_eq!(sm.intersection_rect, [0.0, 120.0, 50.0, 10.0]);
        assert!((sm.intersection_ratio - 0.2_f32 as f64).abs() < 1e-9);
        assert_eq!(sm.threshold_index, 1);

        // Edge-touching box is intersecting with ratio 0.0.
        let edge = compute_intersection(IntersectionInput {
            time: 3.0,
            root_bounds_base: base,
            root_is_scroll_or_viewport: false,
            root_margin: &root_margin,
            scroll_margin: &MarginBox::default(),
            thresholds: &[0.0],
            track_visibility: false,
            target_connected_in_root: true,
            target_rect: Some(RectBox::from_xywh(0.0, 100.0, 50.0, 50.0)),
            scroll_clips: &[],
            target_visible: true,
        });
        assert!(edge.is_intersecting);
        assert_eq!(edge.intersection_ratio, 0.0);
        assert_eq!(edge.threshold_index, 1);
    }

    #[test]
    fn resize_snapshot_respects_writing_mode_and_dpr() {
        let g = Geometry {
            content_width: 100.0,
            content_height: 50.0,
            border_width: 150.0,
            border_height: 80.0,
            padding_left: 20.0,
            padding_top: 10.0,
            vertical_writing_mode: true,
            ..Geometry::default()
        };
        let snap = ResizeSnapshot::compute(Some(g), 2.0);
        assert_eq!(snap.content_rect, [20.0, 10.0, 100.0, 50.0]);
        assert_eq!(
            snap.content_box,
            BoxSize {
                inline_size: 50.0,
                block_size: 100.0
            }
        );
        assert_eq!(
            snap.border_box,
            BoxSize {
                inline_size: 80.0,
                block_size: 150.0
            }
        );
        assert_eq!(
            snap.device_pixel_content_box,
            BoxSize {
                inline_size: 100.0,
                block_size: 200.0
            }
        );
    }
}
