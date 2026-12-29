use pyv8c_web_macros::web_interface;

pub fn read_only(x: f64, y: f64, width: f64, height: f64) -> crate::Object {
    crate::Object::new("DOMRectReadOnly", None, Rect::new(x, y, width, height))
}

#[derive(Clone)]
pub(crate) struct Rect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

#[web_interface("DOMRectReadOnly", writable = "DOMRect")]
impl Rect {
    #[constructor]
    #[static_method("fromRect")]
    pub(crate) fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    #[getter]
    fn x(&self) -> f64 {
        self.x
    }

    #[setter("x")]
    fn set_x(&mut self, value: f64) {
        self.x = value;
    }

    #[getter]
    fn y(&self) -> f64 {
        self.y
    }

    #[setter("y")]
    fn set_y(&mut self, value: f64) {
        self.y = value;
    }

    #[getter]
    fn width(&self) -> f64 {
        self.width
    }

    #[setter("width")]
    fn set_width(&mut self, value: f64) {
        self.width = value;
    }

    #[getter]
    fn height(&self) -> f64 {
        self.height
    }

    #[setter("height")]
    fn set_height(&mut self, value: f64) {
        self.height = value;
    }

    #[getter]
    fn top(&self) -> f64 {
        edge(self.y, self.height, |a, b| a < b)
    }

    #[getter]
    fn right(&self) -> f64 {
        edge(self.x, self.width, |a, b| a > b)
    }

    #[getter]
    fn bottom(&self) -> f64 {
        edge(self.y, self.height, |a, b| a > b)
    }

    #[getter]
    fn left(&self) -> f64 {
        edge(self.x, self.width, |a, b| a < b)
    }

    #[method("toJSON")]
    fn to_json(&self) -> Vec<(&'static str, f64)> {
        vec![
            ("x", self.x),
            ("y", self.y),
            ("width", self.width),
            ("height", self.height),
            ("top", self.top()),
            ("right", self.right()),
            ("bottom", self.bottom()),
            ("left", self.left()),
        ]
    }
}

// Blink uses NaN-propagating min/max, keeping the origin on ties (including
// signed zero). Rust f64::min/max instead ignore single NaN operands.
fn edge(start: f64, span: f64, prefer_end: impl FnOnce(f64, f64) -> bool) -> f64 {
    let end = start + span;
    if end.is_nan() || prefer_end(end, start) {
        end
    } else {
        start
    }
}
