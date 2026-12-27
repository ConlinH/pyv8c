//! Adapter for explicitly registered Python transports. No Python objects cross
//! into the request data or V8; Rust owns both snapshots and cancellation.
use crate::{CallbackId, NativeError};
use pyo3::{exceptions::PyValueError, prelude::*};
use pyv8c_core::{
    Hook, HttpError, ProfilePersistence, Request, Response, Session, TransportConfig,
};
use pyv8c_host_client::{PageFetchBody, PageFetchSpec};
use std::{cell::Cell, path::Path, sync::Arc};

pub type Input = (String, String, Vec<(String, String)>, Vec<u8>);
pub type FetchInput = (
    String,
    String,
    Vec<(String, String)>,
    Option<Vec<u8>>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);
type CookieTuple = (
    String,
    String,
    String,
    String,
    bool,
    bool,
    bool,
    String,
    Option<f64>,
);
type Output = (u16, Vec<u8>, Vec<(String, Vec<u8>)>, String);

thread_local! { static INVOKING: Cell<bool> = const{Cell::new(false)}; }
pub fn in_hook() -> bool {
    INVOKING.get()
}

fn hook(callback: Py<PyAny>) -> PyResult<Hook> {
    let id = CallbackId::register(callback)?;
    Ok(Arc::new(move |request| {
        struct Guard;
        impl Drop for Guard {
            fn drop(&mut self) {
                INVOKING.set(false);
            }
        }
        INVOKING.set(true);
        let _guard = Guard;
        id.invoke(|callback| {
            let args = (
                &request.url,
                &request.method,
                &request.headers,
                request.body.as_slice(),
            );
            let result: Option<Output> = callback.call1(args)?.extract()?;
            Ok(result.map(|(status, body, headers, url)| Response {
                status,
                body,
                headers,
                url,
            }))
        })
        .map_err(HttpError::msg)
    }))
}

#[pyclass(frozen)]
pub struct Transport(TransportConfig);

#[pymethods]
impl Transport {
    fn capabilities(&self) -> PyResult<String> {
        self.0
            .capabilities()
            .map(|data| data.to_string())
            .map_err(|e| NativeError::new_err(e.to_string()))
    }

    #[new]
    #[pyo3(signature=(patch=None,base=None,profiles=None))]
    fn new(patch: Option<&str>, base: Option<&Self>, profiles: Option<&str>) -> PyResult<Self> {
        let config = match (base, profiles) {
            (Some(base), None) => base.0.clone(),
            (Some(_), Some(_)) => {
                return Err(NativeError::new_err(
                    "TLS profiles are fixed by the Browser and cannot be replaced on a Profile",
                ));
            }
            (None, Some(profiles)) => TransportConfig::with_profiles(profiles)
                .map_err(|e| NativeError::new_err(format!("invalid TLS profiles: {e:#}")))?,
            (None, None) => TransportConfig::default(),
        };
        match patch {
            None => Ok(Self(config)),
            Some(patch) => config
                .with_patch(patch)
                .map(Self)
                .map_err(|e| NativeError::new_err(format!("invalid transport: {e:#}"))),
        }
    }

    #[getter]
    fn json(&self) -> PyResult<String> {
        self.0
            .json()
            .map_err(|e| NativeError::new_err(e.to_string()))
    }
}

#[pyclass(frozen)]
pub struct Network {
    transport: Session,
    pub profile: Arc<crate::host::ProfileState>,
    persistence: Option<Arc<ProfilePersistence>>,
}
#[pymethods]
impl Network {
    #[new]
    #[pyo3(signature=(env,config,interceptor=None,loader=None,logs=None,user_data_dir=None,persist_session_cookies=false))]
    #[allow(clippy::too_many_arguments)]
    fn new(
        py: Python<'_>,
        env: &crate::Environment,
        config: &Transport,
        interceptor: Option<Py<PyAny>>,
        loader: Option<Py<PyAny>>,
        logs: Option<&crate::logging::NativeLogs>,
        user_data_dir: Option<String>,
        persist_session_cookies: bool,
    ) -> PyResult<Self> {
        if persist_session_cookies && user_data_dir.is_none() {
            return Err(PyValueError::new_err(
                "persist_session_cookies requires user_data_dir",
            ));
        }
        let opened = if let Some(dir) = user_data_dir {
            if dir.is_empty() {
                return Err(PyValueError::new_err("user_data_dir must be non-empty"));
            }
            Some(
                py.detach(move || {
                    ProfilePersistence::open(Path::new(&dir), persist_session_cookies)
                })
                .map_err(|e| NativeError::new_err(format!("{e:#}")))?,
            )
        } else {
            None
        };
        let env = env.0.clone();
        let config = config.0.clone();
        let interceptor = interceptor.map(hook).transpose()?;
        let loader = loader.map(hook).transpose()?;
        let dispatch = logs
            .map(|logs| logs.context().dispatch())
            .unwrap_or_default();
        let transport = py
            .detach(move || {
                Session::with_log_dispatch(&dispatch, || {
                    Session::with_transport(env, config, interceptor, loader)
                })
            })
            .map_err(|e| NativeError::new_err(e.to_string()))?;
        let profile = crate::host::ProfileState::new(&transport).map_err(NativeError::new_err)?;
        let persistence = if let Some((p, cookies, storage_json)) = opened {
            transport
                .cookies()
                .import_persisted(cookies, persist_session_cookies);
            if let Err(err) = profile.load_storage(&storage_json) {
                p.release();
                return Err(NativeError::new_err(err));
            }
            Some(Arc::new(p))
        } else {
            None
        };
        Ok(Self {
            transport,
            profile,
            persistence,
        })
    }
    #[pyo3(signature=(env,config,interceptor=None,loader=None,logs=None))]
    fn reconfigure(
        &self,
        py: Python<'_>,
        env: &crate::Environment,
        config: &Transport,
        interceptor: Option<Py<PyAny>>,
        loader: Option<Py<PyAny>>,
        logs: Option<&crate::logging::NativeLogs>,
    ) -> PyResult<Self> {
        let env = env.0.clone();
        let config = config.0.clone();
        let interceptor = interceptor.map(hook).transpose()?;
        let loader = loader.map(hook).transpose()?;
        let dispatch = logs
            .map(|logs| logs.context().dispatch())
            .unwrap_or_default();
        let prev = self.transport.clone();
        let transport = py
            .detach(move || {
                Session::with_log_dispatch(&dispatch, || {
                    prev.with_reconfigured(env, config, interceptor, loader)
                })
            })
            .map_err(|e| NativeError::new_err(e.to_string()))?;
        Ok(Self {
            transport,
            profile: self.profile.clone(),
            persistence: self.persistence.clone(),
        })
    }
    fn flush(&self, py: Python<'_>) -> PyResult<()> {
        let Some(persistence) = self.persistence.clone() else {
            return Ok(());
        };
        let jar = self.transport.cookies();
        let profile = self.profile.clone();
        py.detach(move || {
            let cookies = jar.export_persisted(persistence.persist_session_cookies());
            let storage = profile.export_storage().map_err(NativeError::new_err)?;
            persistence
                .save(cookies, &storage)
                .map_err(|e| NativeError::new_err(format!("{e:#}")))
        })
    }
    fn release_persistence(&self, py: Python<'_>) {
        if let Some(persistence) = self.persistence.clone() {
            py.detach(move || persistence.release());
        }
    }
    #[pyo3(signature=(url, include_http_only=true))]
    fn cookies_for(
        &self,
        py: Python<'_>,
        url: String,
        include_http_only: bool,
    ) -> PyResult<Vec<CookieTuple>> {
        let jar = self.transport.cookies();
        let rows = py
            .detach(move || jar.matching(&url, include_http_only))
            .map_err(PyValueError::new_err)?;
        Ok(rows
            .into_iter()
            .map(|c| {
                (
                    c.name,
                    c.value,
                    c.domain,
                    c.path,
                    c.secure,
                    c.http_only,
                    c.host_only,
                    c.same_site,
                    c.expires,
                )
            })
            .collect())
    }
    #[pyo3(signature=(url, include_http_only=true))]
    fn cookie_header(
        &self,
        py: Python<'_>,
        url: String,
        include_http_only: bool,
    ) -> PyResult<String> {
        let jar = self.transport.cookies();
        py.detach(move || jar.header_for(&url, include_http_only))
            .map_err(PyValueError::new_err)
    }
    #[pyo3(signature=(url=None, domain=None, path=None, name=None))]
    fn clear_cookies(
        &self,
        py: Python<'_>,
        url: Option<String>,
        domain: Option<String>,
        path: Option<String>,
        name: Option<String>,
    ) -> PyResult<usize> {
        let jar = self.transport.cookies();
        py.detach(move || {
            jar.clear(
                url.as_deref(),
                domain.as_deref(),
                path.as_deref(),
                name.as_deref(),
            )
        })
        .map_err(PyValueError::new_err)
    }
    fn close(&self, py: Python<'_>) {
        py.detach(|| self.transport.close());
    }
}
impl Network {
    pub fn session(&self) -> Session {
        self.transport.clone()
    }
}

pub fn input((url, method, headers, body): Input) -> Request {
    Request {
        url,
        method,
        headers,
        body,
    }
}

pub fn fetch_spec(
    (url, method, headers, body_bytes, body_text, mode, credentials, redirect): FetchInput,
) -> PyResult<PageFetchSpec> {
    let body = match (body_bytes, body_text) {
        (Some(_), Some(_)) => {
            return Err(PyValueError::new_err(
                "cannot specify both binary and text request body",
            ));
        }
        (Some(bytes), None) => Some(PageFetchBody::Bytes(bytes)),
        (None, Some(text)) => Some(PageFetchBody::Text(text)),
        (None, None) => None,
    };
    Ok(PageFetchSpec {
        url,
        method,
        headers,
        body,
        mode,
        credentials,
        redirect,
    })
}
