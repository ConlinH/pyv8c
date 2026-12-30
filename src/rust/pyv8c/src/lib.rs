mod callbacks;
mod logging;
#[cfg(feature = "navigation")]
mod navigation;
mod operation;
use callbacks::CallbackId;
use operation::{Kind, Pending};

use pyo3::{
    exceptions::{PyImportError, PyRuntimeError, PyTimeoutError, PyValueError},
    prelude::*,
};
use pyv8c_host_client::{self as host, Error, Idl, Override, Owner};
use pyv8c_web::runtime::environment::Environment as Effective;
use std::{
    ffi::CString,
    sync::Arc,
    time::{Duration, Instant},
};

pyo3::create_exception!(_pyv8c, NativeError, PyRuntimeError);

#[pyfunction]
fn initialize(py: Python<'_>, directory: String) -> PyResult<()> {
    let path = CString::new(directory)?;
    py.detach(move || host::initialize(path))
        .map_err(PyImportError::new_err)
}
#[pyfunction]
fn shutdown(py: Python<'_>) -> PyResult<()> {
    guard()?;
    py.detach(host::shutdown).map_err(NativeError::new_err)
}

#[pyfunction]
fn guard() -> PyResult<()> {
    #[cfg(feature = "navigation")]
    let inside_hook = navigation::in_hook();
    #[cfg(not(feature = "navigation"))]
    let inside_hook = false;
    if host::in_callback() || inside_hook {
        return Err(NativeError::new_err(
            "Cannot synchronously reenter the host from a Python extension",
        ));
    }
    Ok(())
}

#[pyfunction]
fn _override_access(py: Python<'_>, ticket: u64, request: String) -> PyResult<String> {
    py.detach(move || host::scope_access(ticket, &request))
        .map_err(pyo3::exceptions::PyReferenceError::new_err)
}

type Input = (
    String,
    String,
    String,
    Option<String>,
    Option<Py<PyAny>>,
    Option<String>,
);
fn process_override(
    (interface, member, kind, fixed, callback, script): Input,
) -> PyResult<Override> {
    match (fixed, callback, script) {
        (Some(_), None, None) if Effective::supports(&interface, &member) => {
            Ok(Override::environment(interface, member, kind)?)
        }
        (Some(json), None, None) => Ok(Override::fixed(interface, member, kind, json)?),
        (None, None, Some(source)) => Ok(Override::script(interface, member, kind, source)?),
        (None, Some(callback), None) if kind.starts_with("class_") => {
            let id = CallbackId::register(callback)?;
            Ok(Override::class_member(
                interface,
                member,
                kind,
                move |ticket, args| id.invoke(|callback| callback.call1((ticket, args))?.extract()),
            )?)
        }
        _ => Err(NativeError::new_err("Invalid Web API override target")),
    }
}

#[pyclass(frozen)]
struct FrozenIdl(Idl);

#[pymethods]
impl FrozenIdl {
    #[new]
    fn new(bytes: &[u8]) -> PyResult<Self> {
        Idl::load(Arc::from(bytes))
            .map(Self)
            .map_err(NativeError::new_err)
    }
    #[getter]
    fn version(&self) -> &str {
        self.0.version()
    }
    fn class_info(&self, name: &str) -> PyResult<(bool, bool)> {
        self.0.class_info(name).map_err(NativeError::new_err)
    }
}

#[pyclass(frozen)]
struct NativePage(Option<Owner>);

impl NativePage {
    fn owner(&self) -> &Owner {
        self.0.as_ref().expect("live page")
    }
}

impl Drop for NativePage {
    fn drop(&mut self) {
        // GC can release the last page while an interrupted JS callback is
        // returning to Python. Never wait for its owner holding the GIL.
        let owner = self.0.take();
        Python::try_attach(move |py| py.detach(move || drop(owner)));
    }
}

#[pyclass(frozen)]
struct Environment(Effective, CString);

impl Environment {
    fn freeze(env: Effective) -> PyResult<Self> {
        let json = CString::new(env.json())?;
        Ok(Self(env, json))
    }
}

#[pymethods]
impl Environment {
    #[new]
    #[pyo3(signature=(version,browser=None,profile=None))]
    fn new(version: &str, browser: Option<&str>, profile: Option<&str>) -> PyResult<Self> {
        let env = Effective::new(version, browser, profile)
            .map_err(|e| NativeError::new_err(e.to_string()))?;
        Self::freeze(env)
    }
    #[getter]
    fn json(&self) -> &str {
        self.1.to_str().expect("serialized UTF-8 environment")
    }
    fn with_overrides(
        &self,
        idl: &FrozenIdl,
        entries: Vec<Input>,
    ) -> PyResult<Option<(Self, bool)>> {
        let mut patch = serde_json::json!({});
        for (interface, member, kind, fixed, callback, script) in entries {
            if kind.starts_with("class_") != callback.is_some()
                || script
                    .as_ref()
                    .is_some_and(|s| s.trim().is_empty() || s.contains('\0'))
                || [fixed.is_some(), callback.is_some(), script.is_some()]
                    .into_iter()
                    .filter(|b| *b)
                    .count()
                    != 1
            {
                return Err(NativeError::new_err(
                    "Expected one valid Web API override target",
                ));
            }
            idl.0
                .check_override(&interface, &member, &kind)
                .map_err(NativeError::new_err)?;
            let slot = Effective::override_slot(&mut patch, &interface, &member);
            if slot.is_some() && (kind != "getter" || fixed.is_none()) {
                return Err(NativeError::new_err(format!(
                    "environment override must be a fixed getter: {interface}.{member}"
                )));
            }
            if let Some(json) = fixed {
                let value = serde_json::from_str::<serde_json::Value>(&json)
                    .map_err(|e| NativeError::new_err(e.to_string()))?;
                if let Some(slot) = slot {
                    *slot = value;
                } else if value.is_array() || value.is_object() {
                    return Err(NativeError::new_err("Expected a scalar override"));
                }
            }
        }
        if patch.as_object().is_none_or(|o| o.is_empty()) {
            return Ok(None);
        }
        let next = self
            .0
            .with_patch(&patch.to_string())
            .map_err(|e| NativeError::new_err(e.to_string()))?;
        if next.shares_snapshot(&self.0) {
            return Ok(None);
        }
        let headers_changed = next.user_agent() != self.0.user_agent()
            || next.accept_language() != self.0.accept_language();
        Ok(Some((Self::freeze(next)?, headers_changed)))
    }
}

fn deadline(seconds: f64) -> PyResult<Instant> {
    Duration::try_from_secs_f64(seconds)
        .ok()
        .filter(|d| !d.is_zero())
        .and_then(|d| Instant::now().checked_add(d))
        .ok_or_else(|| PyValueError::new_err("timeout must be finite and positive"))
}
fn mouse_button(value: &str) -> PyResult<host::MouseButton> {
    match value {
        "left" => Ok(host::MouseButton::Left),
        "middle" => Ok(host::MouseButton::Middle),
        "right" => Ok(host::MouseButton::Right),
        _ => Err(PyValueError::new_err(
            "button must be 'left', 'middle', or 'right'",
        )),
    }
}
fn finite_coord(value: f64, name: &str) -> PyResult<f64> {
    if value.is_finite() {
        Ok(value)
    } else {
        Err(PyValueError::new_err(format!("{name} must be finite")))
    }
}
fn delay_duration(seconds: f64) -> PyResult<Duration> {
    Duration::try_from_secs_f64(seconds)
        .map_err(|_| PyValueError::new_err("delay must be finite and non-negative"))
}
fn positive_u32(value: i64, name: &str) -> PyResult<u32> {
    if value >= 1 && value <= i64::from(u32::MAX) {
        Ok(value as u32)
    } else {
        Err(PyValueError::new_err(format!("{name} must be >= 1")))
    }
}
#[cfg(feature = "navigation")]
fn load_state(value: &str, name: &str) -> PyResult<host::LoadState> {
    match value {
        "commit" => Ok(host::LoadState::Commit),
        "domcontentloaded" => Ok(host::LoadState::DomContentLoaded),
        "load" => Ok(host::LoadState::Load),
        _ => Err(PyValueError::new_err(format!(
            "{name} must be 'commit', 'domcontentloaded', or 'load'"
        ))),
    }
}
fn operation_error(error: Error) -> PyErr {
    match error {
        Error::Timeout => {
            PyTimeoutError::new_err("Page operation exceeded its deadline (status=14)")
        }
        Error::Closed => {
            let error = NativeError::new_err("Page closed or operation cancelled");
            Python::attach(|py| error.value(py).setattr("status", 4))
                .err()
                .unwrap_or(error)
        }
        Error::StaleDocument => {
            let error = NativeError::new_err("Document operation was superseded (status=11)");
            Python::attach(|py| error.value(py).setattr("status", 11))
                .err()
                .unwrap_or(error)
        }
        Error::Failed(message) => NativeError::new_err(message),
    }
}
#[pymethods]
impl NativePage {
    #[new]
    #[pyo3(signature=(idl,environment,entries,network,trace=None,logs=None))]
    fn new(
        py: Python<'_>,
        idl: &FrozenIdl,
        environment: &Environment,
        entries: Vec<Input>,
        network: Option<&Bound<'_, PyAny>>,
        trace: Option<String>,
        logs: Option<PyRef<'_, logging::NativeLogs>>,
    ) -> PyResult<Self> {
        guard()?;
        let environment = Some(environment.1.clone());
        let overrides = entries
            .into_iter()
            .map(process_override)
            .collect::<PyResult<Vec<_>>>()?;
        let bytes = idl.0.bytes();
        let logs = logs.as_ref().map(|logs| logs.context());
        #[cfg(feature = "navigation")]
        let network = network
            .ok_or_else(|| NativeError::new_err("Profile network is required"))?
            .extract::<PyRef<'_, navigation::Network>>()?;
        #[cfg(feature = "navigation")]
        let (network, profile_state) = (Some(network.session()), Some(network.profile.clone()));
        #[cfg(not(feature = "navigation"))]
        let profile_state = None;
        #[cfg(not(feature = "navigation"))]
        let network = match network {
            None => None,
            Some(_) => return Err(NativeError::new_err("Network support was not built")),
        };
        py.detach(move || {
            Owner::start(
                bytes,
                environment,
                overrides,
                trace,
                network,
                profile_state,
                logs,
            )
        })
        .map(|owner| Self(Some(owner)))
        .map_err(NativeError::new_err)
    }
    #[pyo3(signature=(source, timeout=Some(30.0), filename=None))]
    fn evaluate(
        &self,
        py: Python<'_>,
        source: String,
        timeout: Option<f64>,
        filename: Option<String>,
    ) -> PyResult<String> {
        guard()?;
        if source.contains('\0') {
            return Err(PyValueError::new_err("source contains NUL"));
        }
        let deadline = timeout.map(deadline).transpose()?;
        py.detach(|| self.owner().evaluate(source, deadline, filename))
            .map_err(operation_error)
    }
    #[pyo3(signature=(source, timeout, filename=None))]
    fn submit(
        &self,
        py: Python<'_>,
        source: String,
        timeout: Option<f64>,
        filename: Option<String>,
    ) -> PyResult<Pending> {
        guard()?;
        if source.contains('\0') {
            return Err(PyValueError::new_err("source contains NUL"));
        }
        let end = timeout.map(deadline).transpose()?;
        let op = py
            .detach(|| self.owner().submit(source, end, filename))
            .map_err(operation_error)?;
        Ok(Pending(Kind::Script(op)))
    }
    #[pyo3(signature=(source, timeout=Some(30.0), filename=None))]
    fn evaluate_json(
        &self,
        py: Python<'_>,
        source: String,
        timeout: Option<f64>,
        filename: Option<String>,
    ) -> PyResult<String> {
        guard()?;
        if source.contains('\0') {
            return Err(PyValueError::new_err("source contains NUL"));
        }
        let deadline = timeout.map(deadline).transpose()?;
        py.detach(|| self.owner().evaluate_json(source, deadline, filename))
            .map_err(operation_error)
    }
    #[pyo3(signature=(source, timeout, filename=None))]
    fn submit_json(
        &self,
        py: Python<'_>,
        source: String,
        timeout: Option<f64>,
        filename: Option<String>,
    ) -> PyResult<Pending> {
        guard()?;
        if source.contains('\0') {
            return Err(PyValueError::new_err("source contains NUL"));
        }
        let end = timeout.map(deadline).transpose()?;
        let op = py
            .detach(|| self.owner().submit_json(source, end, filename))
            .map_err(operation_error)?;
        Ok(Pending(Kind::Script(op)))
    }
    #[pyo3(signature=(expression, timeout=30.0))]
    fn wait_for(&self, py: Python<'_>, expression: String, timeout: f64) -> PyResult<()> {
        guard()?;
        if expression.contains('\0') {
            return Err(PyValueError::new_err("expression contains NUL"));
        }
        let end = deadline(timeout)?;
        py.detach(|| self.owner().wait_for(expression, end))
            .map_err(operation_error)
    }
    #[pyo3(signature=(expression, timeout=30.0))]
    fn submit_wait_for(
        &self,
        py: Python<'_>,
        expression: String,
        timeout: f64,
    ) -> PyResult<Pending> {
        guard()?;
        if expression.contains('\0') {
            return Err(PyValueError::new_err("expression contains NUL"));
        }
        let end = deadline(timeout)?;
        let op = py
            .detach(|| self.owner().submit_wait_for(expression, end))
            .map_err(operation_error)?;
        Ok(Pending(Kind::Ready(op)))
    }
    #[pyo3(signature=(selector, timeout=30.0))]
    fn wait_for_selector(&self, py: Python<'_>, selector: String, timeout: f64) -> PyResult<()> {
        guard()?;
        let end = deadline(timeout)?;
        py.detach(|| self.owner().wait_for_selector(selector, end))
            .map_err(operation_error)
    }
    #[pyo3(signature=(selector, timeout=30.0))]
    fn submit_wait_for_selector(
        &self,
        py: Python<'_>,
        selector: String,
        timeout: f64,
    ) -> PyResult<Pending> {
        guard()?;
        let end = deadline(timeout)?;
        let op = py
            .detach(|| self.owner().submit_wait_for_selector(selector, end))
            .map_err(operation_error)?;
        Ok(Pending(Kind::Ready(op)))
    }
    #[pyo3(signature=(selector, force=false, timeout=30.0))]
    fn hover(&self, py: Python<'_>, selector: String, force: bool, timeout: f64) -> PyResult<()> {
        guard()?;
        let end = deadline(timeout)?;
        let spec = host::InputSpec::Hover { selector, force };
        py.detach(|| self.owner().input(spec, end))
            .map_err(operation_error)
    }
    #[pyo3(signature=(selector, force=false, timeout=30.0))]
    fn submit_hover(
        &self,
        py: Python<'_>,
        selector: String,
        force: bool,
        timeout: f64,
    ) -> PyResult<Pending> {
        guard()?;
        let end = deadline(timeout)?;
        let spec = host::InputSpec::Hover { selector, force };
        let op = py
            .detach(|| self.owner().submit_input(spec, end))
            .map_err(operation_error)?;
        Ok(Pending(Kind::Ready(op)))
    }
    #[pyo3(signature=(selector, button="left", click_count=1, delay=0.0, force=false, timeout=30.0))]
    fn click(
        &self,
        py: Python<'_>,
        selector: String,
        button: &str,
        click_count: i64,
        delay: f64,
        force: bool,
        timeout: f64,
    ) -> PyResult<()> {
        guard()?;
        let spec = host::InputSpec::ClickSelector {
            selector,
            button: mouse_button(button)?,
            click_count: positive_u32(click_count, "click_count")?,
            delay: delay_duration(delay)?,
            force,
        };
        let end = deadline(timeout)?;
        py.detach(|| self.owner().input(spec, end))
            .map_err(operation_error)
    }
    #[pyo3(signature=(selector, button="left", click_count=1, delay=0.0, force=false, timeout=30.0))]
    fn submit_click(
        &self,
        py: Python<'_>,
        selector: String,
        button: &str,
        click_count: i64,
        delay: f64,
        force: bool,
        timeout: f64,
    ) -> PyResult<Pending> {
        guard()?;
        let spec = host::InputSpec::ClickSelector {
            selector,
            button: mouse_button(button)?,
            click_count: positive_u32(click_count, "click_count")?,
            delay: delay_duration(delay)?,
            force,
        };
        let end = deadline(timeout)?;
        let op = py
            .detach(|| self.owner().submit_input(spec, end))
            .map_err(operation_error)?;
        Ok(Pending(Kind::Ready(op)))
    }
    #[pyo3(signature=(x, y, steps=1, timeout=30.0))]
    fn mouse_move(&self, py: Python<'_>, x: f64, y: f64, steps: i64, timeout: f64) -> PyResult<()> {
        guard()?;
        let spec = host::InputSpec::MouseMove {
            x: finite_coord(x, "x")?,
            y: finite_coord(y, "y")?,
            steps: positive_u32(steps, "steps")?,
        };
        let end = deadline(timeout)?;
        py.detach(|| self.owner().input(spec, end))
            .map_err(operation_error)
    }
    #[pyo3(signature=(x, y, steps=1, timeout=30.0))]
    fn submit_mouse_move(
        &self,
        py: Python<'_>,
        x: f64,
        y: f64,
        steps: i64,
        timeout: f64,
    ) -> PyResult<Pending> {
        guard()?;
        let spec = host::InputSpec::MouseMove {
            x: finite_coord(x, "x")?,
            y: finite_coord(y, "y")?,
            steps: positive_u32(steps, "steps")?,
        };
        let end = deadline(timeout)?;
        let op = py
            .detach(|| self.owner().submit_input(spec, end))
            .map_err(operation_error)?;
        Ok(Pending(Kind::Ready(op)))
    }
    #[pyo3(signature=(button="left", click_count=1, timeout=30.0))]
    fn mouse_down(
        &self,
        py: Python<'_>,
        button: &str,
        click_count: i64,
        timeout: f64,
    ) -> PyResult<()> {
        guard()?;
        let spec = host::InputSpec::MouseDown {
            button: mouse_button(button)?,
            click_count: positive_u32(click_count, "click_count")?,
        };
        let end = deadline(timeout)?;
        py.detach(|| self.owner().input(spec, end))
            .map_err(operation_error)
    }
    #[pyo3(signature=(button="left", click_count=1, timeout=30.0))]
    fn submit_mouse_down(
        &self,
        py: Python<'_>,
        button: &str,
        click_count: i64,
        timeout: f64,
    ) -> PyResult<Pending> {
        guard()?;
        let spec = host::InputSpec::MouseDown {
            button: mouse_button(button)?,
            click_count: positive_u32(click_count, "click_count")?,
        };
        let end = deadline(timeout)?;
        let op = py
            .detach(|| self.owner().submit_input(spec, end))
            .map_err(operation_error)?;
        Ok(Pending(Kind::Ready(op)))
    }
    #[pyo3(signature=(button="left", click_count=1, timeout=30.0))]
    fn mouse_up(
        &self,
        py: Python<'_>,
        button: &str,
        click_count: i64,
        timeout: f64,
    ) -> PyResult<()> {
        guard()?;
        let spec = host::InputSpec::MouseUp {
            button: mouse_button(button)?,
            click_count: positive_u32(click_count, "click_count")?,
        };
        let end = deadline(timeout)?;
        py.detach(|| self.owner().input(spec, end))
            .map_err(operation_error)
    }
    #[pyo3(signature=(button="left", click_count=1, timeout=30.0))]
    fn submit_mouse_up(
        &self,
        py: Python<'_>,
        button: &str,
        click_count: i64,
        timeout: f64,
    ) -> PyResult<Pending> {
        guard()?;
        let spec = host::InputSpec::MouseUp {
            button: mouse_button(button)?,
            click_count: positive_u32(click_count, "click_count")?,
        };
        let end = deadline(timeout)?;
        let op = py
            .detach(|| self.owner().submit_input(spec, end))
            .map_err(operation_error)?;
        Ok(Pending(Kind::Ready(op)))
    }
    #[pyo3(signature=(x, y, button="left", click_count=1, delay=0.0, timeout=30.0))]
    fn mouse_click(
        &self,
        py: Python<'_>,
        x: f64,
        y: f64,
        button: &str,
        click_count: i64,
        delay: f64,
        timeout: f64,
    ) -> PyResult<()> {
        guard()?;
        let spec = host::InputSpec::MouseClick {
            x: finite_coord(x, "x")?,
            y: finite_coord(y, "y")?,
            button: mouse_button(button)?,
            click_count: positive_u32(click_count, "click_count")?,
            delay: delay_duration(delay)?,
        };
        let end = deadline(timeout)?;
        py.detach(|| self.owner().input(spec, end))
            .map_err(operation_error)
    }
    #[pyo3(signature=(x, y, button="left", click_count=1, delay=0.0, timeout=30.0))]
    fn submit_mouse_click(
        &self,
        py: Python<'_>,
        x: f64,
        y: f64,
        button: &str,
        click_count: i64,
        delay: f64,
        timeout: f64,
    ) -> PyResult<Pending> {
        guard()?;
        let spec = host::InputSpec::MouseClick {
            x: finite_coord(x, "x")?,
            y: finite_coord(y, "y")?,
            button: mouse_button(button)?,
            click_count: positive_u32(click_count, "click_count")?,
            delay: delay_duration(delay)?,
        };
        let end = deadline(timeout)?;
        let op = py
            .detach(|| self.owner().submit_input(spec, end))
            .map_err(operation_error)?;
        Ok(Pending(Kind::Ready(op)))
    }
    #[pyo3(signature=(delta_x, delta_y, timeout=30.0))]
    fn mouse_wheel(
        &self,
        py: Python<'_>,
        delta_x: f64,
        delta_y: f64,
        timeout: f64,
    ) -> PyResult<()> {
        guard()?;
        let spec = host::InputSpec::MouseWheel {
            delta_x: finite_coord(delta_x, "delta_x")?,
            delta_y: finite_coord(delta_y, "delta_y")?,
        };
        let end = deadline(timeout)?;
        py.detach(|| self.owner().input(spec, end))
            .map_err(operation_error)
    }
    #[pyo3(signature=(delta_x, delta_y, timeout=30.0))]
    fn submit_mouse_wheel(
        &self,
        py: Python<'_>,
        delta_x: f64,
        delta_y: f64,
        timeout: f64,
    ) -> PyResult<Pending> {
        guard()?;
        let spec = host::InputSpec::MouseWheel {
            delta_x: finite_coord(delta_x, "delta_x")?,
            delta_y: finite_coord(delta_y, "delta_y")?,
        };
        let end = deadline(timeout)?;
        let op = py
            .detach(|| self.owner().submit_input(spec, end))
            .map_err(operation_error)?;
        Ok(Pending(Kind::Ready(op)))
    }
    #[pyo3(signature=(key, timeout=30.0))]
    fn keyboard_down(&self, py: Python<'_>, key: String, timeout: f64) -> PyResult<()> {
        guard()?;
        if key.is_empty() {
            return Err(PyValueError::new_err("key must not be empty"));
        }
        let spec = host::InputSpec::KeyDown { key };
        let end = deadline(timeout)?;
        py.detach(|| self.owner().input(spec, end))
            .map_err(operation_error)
    }
    #[pyo3(signature=(key, timeout=30.0))]
    fn submit_keyboard_down(&self, py: Python<'_>, key: String, timeout: f64) -> PyResult<Pending> {
        guard()?;
        if key.is_empty() {
            return Err(PyValueError::new_err("key must not be empty"));
        }
        let spec = host::InputSpec::KeyDown { key };
        let end = deadline(timeout)?;
        let op = py
            .detach(|| self.owner().submit_input(spec, end))
            .map_err(operation_error)?;
        Ok(Pending(Kind::Ready(op)))
    }
    #[pyo3(signature=(key, timeout=30.0))]
    fn keyboard_up(&self, py: Python<'_>, key: String, timeout: f64) -> PyResult<()> {
        guard()?;
        if key.is_empty() {
            return Err(PyValueError::new_err("key must not be empty"));
        }
        let spec = host::InputSpec::KeyUp { key };
        let end = deadline(timeout)?;
        py.detach(|| self.owner().input(spec, end))
            .map_err(operation_error)
    }
    #[pyo3(signature=(key, timeout=30.0))]
    fn submit_keyboard_up(&self, py: Python<'_>, key: String, timeout: f64) -> PyResult<Pending> {
        guard()?;
        if key.is_empty() {
            return Err(PyValueError::new_err("key must not be empty"));
        }
        let spec = host::InputSpec::KeyUp { key };
        let end = deadline(timeout)?;
        let op = py
            .detach(|| self.owner().submit_input(spec, end))
            .map_err(operation_error)?;
        Ok(Pending(Kind::Ready(op)))
    }
    #[pyo3(signature=(key, delay=0.0, timeout=30.0))]
    fn keyboard_press(
        &self,
        py: Python<'_>,
        key: String,
        delay: f64,
        timeout: f64,
    ) -> PyResult<()> {
        guard()?;
        if key.is_empty() {
            return Err(PyValueError::new_err("key must not be empty"));
        }
        let spec = host::InputSpec::KeyPress {
            key,
            delay: delay_duration(delay)?,
        };
        let end = deadline(timeout)?;
        py.detach(|| self.owner().input(spec, end))
            .map_err(operation_error)
    }
    #[pyo3(signature=(key, delay=0.0, timeout=30.0))]
    fn submit_keyboard_press(
        &self,
        py: Python<'_>,
        key: String,
        delay: f64,
        timeout: f64,
    ) -> PyResult<Pending> {
        guard()?;
        if key.is_empty() {
            return Err(PyValueError::new_err("key must not be empty"));
        }
        let spec = host::InputSpec::KeyPress {
            key,
            delay: delay_duration(delay)?,
        };
        let end = deadline(timeout)?;
        let op = py
            .detach(|| self.owner().submit_input(spec, end))
            .map_err(operation_error)?;
        Ok(Pending(Kind::Ready(op)))
    }
    #[pyo3(signature=(text, delay=0.0, timeout=30.0))]
    fn keyboard_type(
        &self,
        py: Python<'_>,
        text: String,
        delay: f64,
        timeout: f64,
    ) -> PyResult<()> {
        guard()?;
        let spec = host::InputSpec::KeyType {
            text,
            delay: delay_duration(delay)?,
        };
        let end = deadline(timeout)?;
        py.detach(|| self.owner().input(spec, end))
            .map_err(operation_error)
    }
    #[pyo3(signature=(text, delay=0.0, timeout=30.0))]
    fn submit_keyboard_type(
        &self,
        py: Python<'_>,
        text: String,
        delay: f64,
        timeout: f64,
    ) -> PyResult<Pending> {
        guard()?;
        let spec = host::InputSpec::KeyType {
            text,
            delay: delay_duration(delay)?,
        };
        let end = deadline(timeout)?;
        let op = py
            .detach(|| self.owner().submit_input(spec, end))
            .map_err(operation_error)?;
        Ok(Pending(Kind::Ready(op)))
    }
    #[pyo3(signature=(text, timeout=30.0))]
    fn keyboard_insert_text(&self, py: Python<'_>, text: String, timeout: f64) -> PyResult<()> {
        guard()?;
        let spec = host::InputSpec::InsertText { text };
        let end = deadline(timeout)?;
        py.detach(|| self.owner().input(spec, end))
            .map_err(operation_error)
    }
    #[pyo3(signature=(text, timeout=30.0))]
    fn submit_keyboard_insert_text(
        &self,
        py: Python<'_>,
        text: String,
        timeout: f64,
    ) -> PyResult<Pending> {
        guard()?;
        let spec = host::InputSpec::InsertText { text };
        let end = deadline(timeout)?;
        let op = py
            .detach(|| self.owner().submit_input(spec, end))
            .map_err(operation_error)?;
        Ok(Pending(Kind::Ready(op)))
    }
    #[pyo3(signature=(selector, key, delay=0.0, force=false, timeout=30.0))]
    fn press(
        &self,
        py: Python<'_>,
        selector: String,
        key: String,
        delay: f64,
        force: bool,
        timeout: f64,
    ) -> PyResult<()> {
        guard()?;
        if key.is_empty() {
            return Err(PyValueError::new_err("key must not be empty"));
        }
        let spec = host::InputSpec::PressSelector {
            selector,
            key,
            delay: delay_duration(delay)?,
            force,
        };
        let end = deadline(timeout)?;
        py.detach(|| self.owner().input(spec, end))
            .map_err(operation_error)
    }
    #[pyo3(signature=(selector, key, delay=0.0, force=false, timeout=30.0))]
    fn submit_press(
        &self,
        py: Python<'_>,
        selector: String,
        key: String,
        delay: f64,
        force: bool,
        timeout: f64,
    ) -> PyResult<Pending> {
        guard()?;
        if key.is_empty() {
            return Err(PyValueError::new_err("key must not be empty"));
        }
        let spec = host::InputSpec::PressSelector {
            selector,
            key,
            delay: delay_duration(delay)?,
            force,
        };
        let end = deadline(timeout)?;
        let op = py
            .detach(|| self.owner().submit_input(spec, end))
            .map_err(operation_error)?;
        Ok(Pending(Kind::Ready(op)))
    }
    #[pyo3(signature=(selector, text, delay=0.0, force=false, timeout=30.0))]
    fn type_text(
        &self,
        py: Python<'_>,
        selector: String,
        text: String,
        delay: f64,
        force: bool,
        timeout: f64,
    ) -> PyResult<()> {
        guard()?;
        let spec = host::InputSpec::TypeSelector {
            selector,
            text,
            delay: delay_duration(delay)?,
            force,
        };
        let end = deadline(timeout)?;
        py.detach(|| self.owner().input(spec, end))
            .map_err(operation_error)
    }
    #[pyo3(signature=(selector, text, delay=0.0, force=false, timeout=30.0))]
    fn submit_type_text(
        &self,
        py: Python<'_>,
        selector: String,
        text: String,
        delay: f64,
        force: bool,
        timeout: f64,
    ) -> PyResult<Pending> {
        guard()?;
        let spec = host::InputSpec::TypeSelector {
            selector,
            text,
            delay: delay_duration(delay)?,
            force,
        };
        let end = deadline(timeout)?;
        let op = py
            .detach(|| self.owner().submit_input(spec, end))
            .map_err(operation_error)?;
        Ok(Pending(Kind::Ready(op)))
    }
    #[pyo3(signature=(selector, value, force=false, timeout=30.0))]
    fn fill(
        &self,
        py: Python<'_>,
        selector: String,
        value: String,
        force: bool,
        timeout: f64,
    ) -> PyResult<()> {
        guard()?;
        let spec = host::InputSpec::Fill {
            selector,
            value,
            force,
        };
        let end = deadline(timeout)?;
        py.detach(|| self.owner().input(spec, end))
            .map_err(operation_error)
    }
    #[pyo3(signature=(selector, value, force=false, timeout=30.0))]
    fn submit_fill(
        &self,
        py: Python<'_>,
        selector: String,
        value: String,
        force: bool,
        timeout: f64,
    ) -> PyResult<Pending> {
        guard()?;
        let spec = host::InputSpec::Fill {
            selector,
            value,
            force,
        };
        let end = deadline(timeout)?;
        let op = py
            .detach(|| self.owner().submit_input(spec, end))
            .map_err(operation_error)?;
        Ok(Pending(Kind::Ready(op)))
    }
    fn set_content(
        &self,
        py: Python<'_>,
        html: String,
        url: &str,
        timeout: f64,
        wait_until: &str,
    ) -> PyResult<()> {
        let stage = load_state(wait_until, "wait_until")?;
        let end = deadline(timeout)?;
        let url = url.to_owned();
        guard()?;
        py.detach(|| self.owner().set_content(html, url, end, stage))
            .map_err(operation_error)
    }
    #[cfg(feature = "navigation")]
    #[pyo3(signature=(html, url="about:blank", timeout=30.0, wait_until="load"))]
    fn submit_content(
        &self,
        py: Python<'_>,
        html: String,
        url: &str,
        timeout: f64,
        wait_until: &str,
    ) -> PyResult<Pending> {
        let stage = load_state(wait_until, "wait_until")?;
        let end = deadline(timeout)?;
        let url = url.to_owned();
        guard()?;
        let op = py
            .detach(|| self.owner().submit_content(html, url, end, stage))
            .map_err(operation_error)?;
        Ok(Pending(Kind::Script(op)))
    }
    #[cfg(feature = "navigation")]
    fn replace_document(&self, py: Python<'_>) -> PyResult<u64> {
        guard()?;
        py.detach(|| self.owner().replace_document())
            .map_err(operation_error)
    }
    #[getter]
    fn url(&self, py: Python<'_>) -> String {
        py.detach(|| self.owner().url())
    }
    #[getter]
    fn origin(&self, py: Python<'_>) -> String {
        py.detach(|| self.owner().origin())
    }
    #[cfg(feature = "navigation")]
    #[pyo3(signature=(url, timeout=30.0, wait_until="load"))]
    fn goto(
        &self,
        py: Python<'_>,
        url: String,
        timeout: f64,
        wait_until: &str,
    ) -> PyResult<String> {
        let stage = load_state(wait_until, "wait_until")?;
        let end = deadline(timeout)?;
        guard()?;
        py.detach(|| self.owner().goto(&url, end, stage))
            .map_err(operation_error)
    }
    #[cfg(feature = "navigation")]
    #[pyo3(signature=(state="load", timeout=30.0))]
    fn wait_for_load_state(&self, py: Python<'_>, state: &str, timeout: f64) -> PyResult<()> {
        let target = load_state(state, "state")?;
        let end = deadline(timeout)?;
        guard()?;
        py.detach(|| self.owner().wait_for_load_state(target, end))
            .map_err(operation_error)
    }
    #[cfg(feature = "navigation")]
    #[pyo3(signature=(state="load", timeout=30.0))]
    fn submit_load_state(&self, py: Python<'_>, state: &str, timeout: f64) -> PyResult<Pending> {
        let target = load_state(state, "state")?;
        let end = deadline(timeout)?;
        guard()?;
        let op = py
            .detach(|| self.owner().submit_load_state(target, end))
            .map_err(operation_error)?;
        Ok(Pending(Kind::Ready(op)))
    }
    fn diagnostics(&self, py: Python<'_>, reset: bool) -> PyResult<String> {
        guard()?;
        py.detach(|| self.owner().diagnostics(reset))
            .map_err(operation_error)
    }
    fn trace(&self, py: Python<'_>, command: String) -> PyResult<String> {
        guard()?;
        py.detach(|| self.owner().trace(command))
            .map_err(operation_error)
    }
    fn submit_trace(&self, py: Python<'_>, command: String) -> PyResult<Pending> {
        guard()?;
        let op = py
            .detach(|| self.owner().submit_trace(command))
            .map_err(operation_error)?;
        Ok(Pending(Kind::Script(op)))
    }

    #[cfg(feature = "navigation")]
    #[pyo3(signature=(url, timeout=30.0, wait_until="load"))]
    fn submit_navigation(
        &self,
        py: Python<'_>,
        url: String,
        timeout: f64,
        wait_until: &str,
    ) -> PyResult<Pending> {
        let stage = load_state(wait_until, "wait_until")?;
        let end = deadline(timeout)?;
        guard()?;
        let op = py
            .detach(|| self.owner().submit_navigation(url, end, stage))
            .map_err(operation_error)?;
        Ok(Pending(Kind::Script(op)))
    }
    fn request_close(&self) -> PyResult<()> {
        guard()?;
        self.owner().request_close();
        Ok(())
    }
    #[cfg(feature = "navigation")]
    fn request(
        &self,
        py: Python<'_>,
        request: navigation::Input,
        timeout: f64,
    ) -> PyResult<Py<PyAny>> {
        self.submit_request(py, request, timeout)?.result(py, None)
    }
    #[cfg(feature = "navigation")]
    fn submit_request(
        &self,
        py: Python<'_>,
        request: navigation::Input,
        timeout: f64,
    ) -> PyResult<Pending> {
        guard()?;
        let end = deadline(timeout)?;
        let request = navigation::input(request);
        let op = py
            .detach(|| self.owner().submit_request(request, end))
            .map_err(operation_error)?;
        Ok(Pending(Kind::Request(op)))
    }
    #[cfg(feature = "navigation")]
    fn fetch(
        &self,
        py: Python<'_>,
        request: navigation::FetchInput,
        timeout: f64,
    ) -> PyResult<Py<PyAny>> {
        self.submit_fetch(py, request, timeout)?.result(py, None)
    }
    #[cfg(feature = "navigation")]
    fn submit_fetch(
        &self,
        py: Python<'_>,
        request: navigation::FetchInput,
        timeout: f64,
    ) -> PyResult<Pending> {
        guard()?;
        let end = deadline(timeout)?;
        let spec = navigation::fetch_spec(request)?;
        let op = py
            .detach(|| self.owner().submit_page_fetch(spec, end))
            .map_err(operation_error)?;
        Ok(Pending(Kind::Request(op)))
    }
    fn close(&self, py: Python<'_>) -> PyResult<()> {
        guard()?;
        py.detach(|| self.owner().close())
            .map_err(NativeError::new_err)
    }
}

#[pymodule]
fn _pyv8c(module: &Bound<'_, PyModule>) -> PyResult<()> {
    if unsafe { pyo3::ffi::PyInterpreterState_GetID(pyo3::ffi::PyInterpreterState_Get()) } != 0 {
        return Err(PyImportError::new_err("subinterpreters are not supported"));
    }
    module.add_class::<NativePage>()?;
    module.add_class::<logging::NativeLogs>()?;
    module.add_class::<Pending>()?;
    module.add_class::<FrozenIdl>()?;
    module.add_class::<Environment>()?;
    module.add_function(wrap_pyfunction!(guard, module)?)?;
    module.add_function(wrap_pyfunction!(_override_access, module)?)?;
    #[cfg(feature = "navigation")]
    {
        module.add_class::<navigation::Transport>()?;
        module.add_class::<navigation::Network>()?;
    }
    let error = module.py().get_type::<NativeError>();
    error.setattr("status", 15)?;
    module.add("NativeError", error)?;
    module.add_function(wrap_pyfunction!(initialize, module)?)?;
    module.add_function(wrap_pyfunction!(shutdown, module)?)?;
    Ok(())
}
