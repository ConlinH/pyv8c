use pyo3::prelude::*;

mod audio;
mod canvas;
mod dom;
mod font;
mod layout_document;
mod png;


#[pymodule(gil_used = false)]
fn _native(module: &Bound<'_, PyModule>) -> PyResult<()> {
    let py = module.py();
    let audio_module = PyModule::new(py, "pyv8c._native.audio")?;
    audio::register(&audio_module)?;
    module.add("audio", audio_module)?;
    module.add_function(wrap_pyfunction!(png::zlib_level1, module)?)?;

    let dom_module = PyModule::new(py, "pyv8c._native.dom")?;
    dom::register(&dom_module)?;
    dom_module.add("SOURCE_SHA256", env!("DOM_SOURCE_SHA256"))?;
    module.add("dom", dom_module)?;
    module.add_class::<canvas::RasterCanvas>()?;
    module.add_class::<canvas::RasterImage>()?;
    module.add_class::<font::FontFace>()?;
    module.add_class::<font::ShapingFont>()?;
    layout_document::register(module)?;
    Ok(())
}
