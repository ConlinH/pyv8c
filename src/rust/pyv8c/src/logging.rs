use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyv8c_host_client::logging::{self, Event, Format, Level, LogContext};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use crate::{NativeError, guard};

#[pyclass(frozen)]
pub(crate) struct NativeLogs {
    context: Arc<LogContext>,
    output: Option<String>,
}

impl NativeLogs {
    pub(crate) fn context(&self) -> Arc<LogContext> {
        Arc::clone(&self.context)
    }

    fn error(&self, py: Python<'_>, error: logging::Error) -> PyErr {
        if error.stage == "validation" {
            return PyValueError::new_err(error.message);
        }
        failure(py, error, self.output.as_deref(), self.context.stats().ok())
    }
}

fn failure(
    py: Python<'_>,
    error: logging::Error,
    output: Option<&str>,
    stats: Option<logging::Stats>,
) -> PyErr {
    let exc = NativeError::new_err(error.to_string());
    let value = exc.value(py);
    let _ = value.setattr("stage", error.stage);
    let _ = value.setattr("published", error.published);
    let _ = value.setattr("output", output);
    let _ = value.setattr("system_error", error.system_error);
    if let Some(stats) = stats {
        let _ = value.setattr("last_sequence", stats.published);
        let _ = value.setattr("written", stats.written);
        let _ = value.setattr("durable", stats.durable);
    }
    exc
}

fn parse_level(level: &str) -> PyResult<Level> {
    Level::parse(level)
        .filter(|value| value.as_str() == level)
        .ok_or_else(|| PyValueError::new_err("unsupported log level"))
}

fn duration(seconds: f64) -> PyResult<Duration> {
    Duration::try_from_secs_f64(seconds)
        .ok()
        .filter(|duration| !duration.is_zero())
        .ok_or_else(|| PyValueError::new_err("timeout must be finite and positive"))
}

type Stats = (&'static str, u64, u64, u64, u64, u64, Option<String>, u64);

#[pymethods]
impl NativeLogs {
    #[new]
    fn new(
        py: Python<'_>,
        output: Option<String>,
        format: &str,
        level: &str,
        console: bool,
    ) -> PyResult<Self> {
        guard()?;
        let format = match format {
            "loguru" => Format::Loguru,
            "jsonl" => Format::Jsonl,
            _ => return Err(PyValueError::new_err("unsupported log format")),
        };
        let level = parse_level(level)?;
        let context = py
            .detach(|| LogContext::start(output.as_deref().map(Path::new), format, level, console))
            .map_err(|error| failure(py, error, output.as_deref(), None))?;
        Ok(Self { context, output })
    }

    fn write(
        &self,
        py: Python<'_>,
        record: (String, String, String, String),
        source: (String, String, u32),
        timeout: Option<f64>,
    ) -> PyResult<(String, u64)> {
        guard()?;
        let timeout = timeout.map(duration).transpose()?;
        let (level, event, message, fields) = record;
        let (module, function, line) = source;
        let level = parse_level(&level)?;
        let fields = serde_json::from_str(&fields)
            .map_err(|error| PyValueError::new_err(error.to_string()))?;
        let event = Event::new(level, module, function, line, event, message, fields);
        let publish = || self.context.publish_explicit(event, timeout);
        let result = if timeout.is_some() {
            py.detach(publish)
        } else {
            publish()
        };
        result
            .map(|receipt| (receipt.event_id, receipt.publish_sequence))
            .map_err(|error| {
                // Do not acquire the stats lock to describe a failed try-publish.
                if timeout.is_none() && error.stage != "validation" {
                    failure(py, error, self.output.as_deref(), None)
                } else {
                    self.error(py, error)
                }
            })
    }

    fn automatic(&self, py: Python<'_>, name: &str, fields: &str) -> PyResult<()> {
        guard()?;
        if !self.context.enabled(Level::Debug) {
            return Ok(());
        }
        let fields = serde_json::from_str(fields)
            .map_err(|error| PyValueError::new_err(error.to_string()))?;
        let event = Event::new(Level::Debug, "pyv8c.lifecycle", "", 0, name, name, fields);
        // Failure is latched by publish_auto and visible through stats/flush/close.
        py.detach(|| {
            let _ = self.context.publish_auto(event, Duration::from_secs(30));
        });
        Ok(())
    }

    fn flush(&self, py: Python<'_>, timeout: f64) -> PyResult<u64> {
        guard()?;
        let timeout = duration(timeout)?;
        py.detach(|| self.context.flush(timeout))
            .map_err(|error| self.error(py, error))
    }

    fn stats(&self, py: Python<'_>) -> PyResult<Stats> {
        guard()?;
        let stats = self
            .context
            .stats()
            .map_err(|error| failure(py, error, self.output.as_deref(), None))?;
        Ok((
            stats.state,
            stats.published,
            stats.written,
            stats.durable,
            stats.pending,
            stats.backpressure_count,
            stats.last_error,
            stats.console_dropped,
        ))
    }

    fn close(&self, py: Python<'_>) -> PyResult<()> {
        guard()?;
        py.detach(|| self.context.close())
            .map_err(|error| self.error(py, error))
    }
}
