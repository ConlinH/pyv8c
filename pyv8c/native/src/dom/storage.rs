use pyo3::{
    PyTraverseError, PyVisit,
    exceptions::PyAttributeError,
    ffi,
    prelude::*,
    types::{PyDict, PyString, PyTuple, PyType},
};

fn direct(node: &Bound<'_, PyAny>, setter: &Bound<'_, PyAny>) -> PyResult<bool> {
    let ty = node.get_type();
    Ok(ty.is_exact_instance_of::<PyType>() && ty.getattr("__setattr__")?.is(setter))
}
fn field(
    node: &Bound<'_, PyAny>,
    setter: &Bound<'_, PyAny>,
    key: &str,
    value: &Bound<'_, PyAny>,
) -> PyResult<()> {
    let py = node.py();
    let key = PyString::intern(py, key);
    // Descriptors may change the class setter between two assignments.
    if direct(node, setter)? {
        if unsafe { ffi::PyObject_GenericSetAttr(node.as_ptr(), key.as_ptr(), value.as_ptr()) } < 0
        {
            return Err(PyErr::fetch(py));
        }
        Ok(())
    } else {
        node.setattr(key, value)
    }
}

#[pyclass(frozen)]
struct ChildrenGetter(Py<PyAny>);
#[pymethods]
impl ChildrenGetter {
    fn __call__<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        self.0.bind(py).getattr("_children")
    }
    fn __traverse__(&self, visit: PyVisit<'_>) -> Result<(), PyTraverseError> {
        visit.call(&self.0)
    }
}
#[pyfunction(signature=(node, services, setter, /))]
fn initialize_target(
    py: Python<'_>,
    node: &Bound<'_, PyAny>,
    services: &Bound<'_, PyAny>,
    setter: &Bound<'_, PyAny>,
) -> PyResult<()> {
    field(node, setter, "_services", services)?;
    field(node, setter, "_listeners", &PyDict::new(py))?;
    field(node, setter, "_listener_order", 0_i32.into_pyobject(py)?.as_any())?;
    field(node, setter, "_handlers", &PyDict::new(py))
}
#[pyfunction(signature=(node, node_list, setter, /))]
fn create_child_nodes_view<'py>(
    py: Python<'py>,
    node: &Bound<'py, PyAny>,
    node_list: &Bound<'py, PyAny>,
    setter: &Bound<'py, PyAny>,
) -> PyResult<Bound<'py, PyAny>> {
    let kw = PyDict::new(py);
    kw.set_item("owner", node)?;
    kw.set_item(
        "getter",
        Py::new(py, ChildrenGetter(node.clone().unbind()))?,
    )?;
    let view = node_list.call((), Some(&kw))?;
    field(node, setter, "_child_nodes_view", &view)?;
    Ok(view)
}
#[pyfunction(signature=(node, kind, name, value, child_list, node_list, setter, /))]
fn initialize_node<'py>(
    py: Python<'py>,
    node: &Bound<'py, PyAny>,
    kind: &Bound<'py, PyAny>,
    name: &Bound<'py, PyAny>,
    value: &Bound<'py, PyAny>,
    child_list: &Bound<'py, PyAny>,
    node_list: &Bound<'py, PyAny>,
    setter: &Bound<'py, PyAny>,
) -> PyResult<()> {
    for (k, v) in [
        ("nodeType", kind),
        ("nodeName", name),
        ("nodeValue", value),
        ("parentNode", py.None().bind(py)),
    ] {
        field(node, setter, k, v)?;
    }
    let children = if child_list
        .cast_exact::<PyTuple>()
        .is_ok_and(|v| v.is_empty())
    {
        child_list.clone()
    } else {
        child_list.call1((node,))?
    };
    field(node, setter, "_children", &children)?;
    if direct(node, setter)? {
        match node.get_type().getattr("_child_nodes_view") {
            Ok(v) if v.is_none() => return Ok(()),
            Err(e) if !e.is_instance_of::<PyAttributeError>(py) => return Err(e),
            _ => (),
        }
    }
    create_child_nodes_view(py, node, node_list, setter)?;
    Ok(())
}
pub fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(initialize_target, m)?)?;
    m.add_function(wrap_pyfunction!(initialize_node, m)?)?;
    m.add_function(wrap_pyfunction!(create_child_nodes_view, m)?)?;
    Ok(())
}
