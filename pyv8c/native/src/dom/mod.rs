mod fragment;
mod builder;
mod selectors;
mod storage;
use pyo3::prelude::*;

pub fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
    selectors::register(m)?;
    builder::register(m)?;
    storage::register(m)
}
