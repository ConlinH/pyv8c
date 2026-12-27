use pyv8c_web_macros::web_interface;

#[derive(Clone)]
pub(crate) struct Point {
    x: f64,
    y: f64,
    z: f64,
    w: f64,
}

#[web_interface("DOMPointReadOnly", writable = "DOMPoint")]
impl Point {
    #[constructor]
    #[static_method("fromPoint")]
    fn new(x: f64, y: f64, z: f64, #[default(1.0)] w: f64) -> Self {
        Self { x, y, z, w }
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
    fn z(&self) -> f64 {
        self.z
    }

    #[setter("z")]
    fn set_z(&mut self, value: f64) {
        self.z = value;
    }

    #[getter]
    fn w(&self) -> f64 {
        self.w
    }

    #[setter("w")]
    fn set_w(&mut self, value: f64) {
        self.w = value;
    }

    #[method("toJSON")]
    fn to_json(&self) -> Vec<(&'static str, f64)> {
        vec![("x", self.x), ("y", self.y), ("z", self.z), ("w", self.w)]
    }
}

pub fn coords(object: &crate::object::Object) -> Option<[f64; 4]> {
    let p = object.downcast_ref::<Point>()?;
    Some([p.x, p.y, p.z, p.w])
}

pub fn from_coords([x, y, z, w]: [f64; 4]) -> crate::object::Object {
    crate::object::Object::new("DOMPoint", Some("DOMPointReadOnly"), Point { x, y, z, w })
}
