//! Typed pending results. Completion posts only a wake-up to the asyncio loop;
//! Python constructs the returned objects on the waiting thread.
use crate::{CallbackId, guard, operation_error};
use pyo3::{IntoPyObjectExt, exceptions::PyValueError, prelude::*};
use pyv8c_host_client::Operation;
use std::time::Duration;

pub enum Kind {
    Script(Operation<String>),
    Ready(Operation<()>),
    #[cfg(feature = "navigation")]
    Request(Operation<pyv8c_core::Response>),
}

#[pyclass(frozen)]
pub struct Pending(pub Kind);

#[pymethods]
impl Pending {
    fn cancel(&self, py: Python<'_>) -> PyResult<()> {
        guard()?;
        py.detach(|| match &self.0 {
            Kind::Script(op) => op.cancel(),
            Kind::Ready(op) => op.cancel(),
            #[cfg(feature = "navigation")]
            Kind::Request(op) => op.cancel(),
        });
        Ok(())
    }

    pub(crate) fn result(&self, py: Python<'_>, timeout: Option<f64>) -> PyResult<Py<PyAny>> {
        guard()?;
        let duration = timeout
            .map(|s| {
                Duration::try_from_secs_f64(s)
                    .map_err(|_| PyValueError::new_err("timeout must be finite and non-negative"))
            })
            .transpose()?;
        match &self.0 {
            Kind::Script(op) => py
                .detach(|| op.result_ref(duration))
                .map_err(operation_error)?
                .into_py_any(py),
            Kind::Ready(op) => {
                py.detach(|| op.result_ref(duration))
                    .map_err(operation_error)?;
                ().into_py_any(py)
            }
            #[cfg(feature = "navigation")]
            Kind::Request(op) => {
                let out = py
                    .detach(|| op.result_ref(duration))
                    .map_err(operation_error)?;
                // Convert the shared snapshot straight to Python-owned values.
                (
                    out.status,
                    out.body.as_slice(),
                    &out.headers,
                    out.url.as_str(),
                )
                    .into_py_any(py)
            }
        }
    }

    fn subscribe(&self, notify: Py<PyAny>) -> PyResult<()> {
        guard()?;
        let id = CallbackId::register(notify)?;
        let wake = move || {
            // No Python listener remains to wake once the interpreter closes.
            let _ = id.invoke(|notify| {
                if let Err(error) = notify.call0() {
                    error.write_unraisable(notify.py(), Some(notify));
                }
                Ok(())
            });
        };
        match &self.0 {
            Kind::Script(op) => op.subscribe(wake),
            Kind::Ready(op) => op.subscribe(wake),
            #[cfg(feature = "navigation")]
            Kind::Request(op) => op.subscribe(wake),
        }
        Ok(())
    }
}
