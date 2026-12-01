use std::{collections::HashMap, path::PathBuf};

use harfbuzz_rs::{Face, Feature, Font, Shared, Tag, UnicodeBuffer, Variation};
use pyo3::{exceptions::PyValueError, prelude::*, types::PyBytes};

fn tag(text: &str) -> PyResult<Tag> {
    text.parse().map_err(|_| PyValueError::new_err("invalid OpenType tag"))
}

#[pyclass(frozen)]
pub struct FontFace(Shared<Face<'static>>);

#[pymethods]
impl FontFace {
    #[new]
    fn new(path: PathBuf, index: u32) -> PyResult<Self> {
        Ok(Self(Face::from_file(path, index)?.into()))
    }

    #[getter]
    fn upem(&self) -> u32 { self.0.upem() }

    fn table<'py>(&self, py: Python<'py>, name: &str) -> PyResult<Bound<'py, PyBytes>> {
        let table = self.0.table_with_tag(tag(name)?);
        Ok(PyBytes::new(py, table.as_deref().map(|blob| blob.get_data()).unwrap_or_default()))
    }
}

#[pyclass(frozen)]
pub struct ShapingFont(Shared<Font<'static>>);

#[pymethods]
impl ShapingFont {
    #[new]
    #[pyo3(signature = (face, scale, weight=None))]
    fn new(face: &FontFace, scale: i32, weight: Option<f32>) -> Self {
        let mut font = Font::new(face.0.clone());
        font.set_scale(scale, scale);
        if let Some(weight) = weight {
            font.set_variations(&[Variation::new(b"wght", weight)]);
        }
        Self(font.into())
    }

    fn get_nominal_glyph(&self, codepoint: u32) -> Option<u32> {
        self.0.get_nominal_glyph(char::from_u32(codepoint)?)
    }

    fn get_glyph_extents(&self, glyph: u32) -> Option<(i32, i32, i32, i32)> {
        self.0.get_glyph_extents(glyph).map(|e| (e.x_bearing, e.y_bearing, e.width, e.height))
    }

    fn shape(&self, text: &str, features: Option<HashMap<String, u32>>) -> PyResult<Vec<(u32, u32, i32, i32, i32)>> {
        let mut buffer = UnicodeBuffer::new();
        // DOM text layout indexes Python code points, including astral characters.
        for (index, ch) in text.chars().enumerate() {
            buffer = buffer.add(ch as u32, index as u32);
        }
        let features = features.unwrap_or_default().into_iter().map(|(name, value)| {
            Ok(Feature::new(tag(&name)?, value, ..))
        }).collect::<PyResult<Vec<_>>>()?;
        let result = harfbuzz_rs::shape(&self.0, buffer, &features);
        Ok(result.get_glyph_infos().iter().zip(result.get_glyph_positions()).map(|(i, p)| {
            (i.codepoint, i.cluster, p.x_advance, p.x_offset, p.y_offset)
        }).collect())
    }
}
