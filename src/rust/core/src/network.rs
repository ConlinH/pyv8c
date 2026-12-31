//! Per-profile HTTP client and cookie store. All public entry points take plain
//! data; a navigation never borrows an engine, page or Python object.
use crate::cookies::{CookieJar, same_site};
use crate::{
    Environment, FetchOptions, FetchResponse, Hook, Request, Response, TransportConfig,
    request::Hooks,
};
use anyhow::{Context, Result, bail, ensure};
use http::header::{LOCATION, SET_COOKIE};
use http_body_util::BodyExt;
use std::{
    sync::{Arc, Mutex},
    time::Instant,
};
use tokio::{runtime::Runtime, sync::watch};
use url::Url;
use wreq::Client;

#[derive(Clone)]
pub struct Cancel(watch::Sender<bool>);

impl Default for Cancel {
    fn default() -> Self {
        Self::new()
    }
}

impl Cancel {
    pub fn new() -> Self {
        Self(watch::channel(false).0)
    }
    pub fn cancel(&self) {
        self.0.send_replace(true);
    }
    pub fn is_cancelled(&self) -> bool {
        *self.0.borrow()
    }
    pub(crate) async fn cancelled(&self) {
        // subscribe after close is legal; wait_for also checks the current value.
        let _ = self.0.subscribe().wait_for(|&v| v).await;
    }
}

#[derive(Clone, Default)]
pub struct Session(Arc<Profile>);

#[derive(Default)]
pub(crate) struct Profile {
    pub(crate) environment: Environment,
    pub(crate) config: TransportConfig,
    pub(crate) dispatch: tracing::Dispatch,
    pub(crate) closed: Cancel,
    pub(crate) jar: Arc<CookieJar>,
    pub(crate) hooks: Option<Hooks>,
    io: Mutex<Option<Arc<Transport>>>,
}

pub(crate) struct Transport {
    client: Client,
    ws_client: Mutex<Option<Client>>,
    sse_client: Mutex<Option<Client>>,
    runtime: Option<Runtime>,
}

impl Transport {
    pub(crate) fn runtime(&self) -> &Runtime {
        self.runtime.as_ref().expect("live transport")
    }
}

impl Drop for Transport {
    fn drop(&mut self) {
        // A pending operation may release the last transport lease from a
        // worker thread; dropping its runtime synchronously would self-join.
        if tokio::runtime::Handle::try_current().is_ok()
            && let Some(runtime) = self.runtime.take()
        {
            runtime.shutdown_background();
        }
    }
}

impl Session {
    pub fn new() -> Result<Self> {
        Ok(Self::default())
    }

    pub fn with_environment(environment: Environment) -> Result<Self> {
        Self::with_transport(environment, TransportConfig::default(), None, None)
    }

    pub fn with_transport(
        environment: Environment,
        config: TransportConfig,
        interceptor: Option<Hook>,
        loader: Option<Hook>,
    ) -> Result<Self> {
        Ok(Self(Arc::new(Profile {
            dispatch: tracing::dispatcher::get_default(Clone::clone),
            hooks: Hooks::new(interceptor, loader)?,
            environment,
            config,
            closed: Cancel::default(),
            jar: Arc::default(),
            io: Mutex::default(),
        })))
    }
    pub fn with_reconfigured(
        &self,
        environment: Environment,
        config: TransportConfig,
        interceptor: Option<Hook>,
        loader: Option<Hook>,
    ) -> Result<Self> {
        Ok(Self(Arc::new(Profile {
            dispatch: tracing::dispatcher::get_default(Clone::clone),
            hooks: Hooks::new(interceptor, loader)?,
            environment,
            config,
            closed: Cancel::default(),
            jar: self.0.jar.clone(),
            io: Mutex::default(),
        })))
    }
    /// Scope construction so hooks and async work inherit the Browser subscriber.
    pub fn with_log_dispatch<T>(dispatch: &tracing::Dispatch, create: impl FnOnce() -> T) -> T {
        tracing::dispatcher::with_default(dispatch, create)
    }
    pub fn close(&self) {
        self.0.closed.cancel();
        if let Some(hooks) = &self.0.hooks {
            hooks.close();
        }
        self.0.io.lock().unwrap_or_else(|e| e.into_inner()).take();
        tracing::dispatcher::with_default(&self.0.dispatch, || {
            tracing::debug!(target: "pyv8c.network", "network.closed");
        });
    }

    pub fn cookie(&self, url: &str) -> String {
        self.0.jar.script_value(url)
    }

    pub fn log_dispatch(&self) -> tracing::Dispatch {
        self.0.dispatch.clone()
    }

    pub fn cookies(&self) -> Arc<CookieJar> {
        self.0.jar.clone()
    }

    pub(crate) fn transport(&self) -> Result<Arc<Transport>> {
        let mut io = self.0.io.lock().unwrap_or_else(|e| e.into_inner());
        ensure!(!self.0.closed.is_cancelled(), "profile closed");
        if let Some(transport) = &*io {
            return Ok(transport.clone());
        }
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("pyv8c-http")
            .enable_all()
            .build()?;
        let client = self.0.config.client()?;
        let transport = Arc::new(Transport {
            client,
            ws_client: Mutex::default(),
            sse_client: Mutex::default(),
            runtime: Some(runtime),
        });
        *io = Some(transport.clone());
        Ok(transport)
    }

    pub(crate) fn ws_client(&self, transport: &Transport) -> Result<Client> {
        let mut slot = transport
            .ws_client
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(client) = &*slot {
            return Ok(client.clone());
        }
        let client = self.0.config.ws_client()?;
        *slot = Some(client.clone());
        Ok(client)
    }

    pub(crate) fn sse_client(&self, transport: &Transport) -> Result<Client> {
        let mut slot = transport
            .sse_client
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(client) = &*slot {
            return Ok(client.clone());
        }
        let client = self.0.config.sse_client()?;
        *slot = Some(client.clone());
        Ok(client)
    }

    pub(crate) fn profile(&self) -> &Arc<Profile> {
        &self.0
    }

    pub(crate) fn active(&self, cancel: &Cancel, deadline: Instant) -> Result<()> {
        ensure!(!self.0.closed.is_cancelled(), "profile closed");
        ensure!(!cancel.is_cancelled(), "navigation cancelled");
        ensure!(Instant::now() < deadline, "navigation timed out");
        Ok(())
    }

    pub(crate) fn run<T, F>(
        &self,
        cancel: &Cancel,
        deadline: Instant,
        load: impl FnOnce(Client) -> F,
    ) -> Result<T>
    where
        F: Future<Output = Result<T>>,
    {
        self.active(cancel, deadline)?;
        let io = self.transport()?;
        use tracing::instrument::WithSubscriber;
        io.runtime().block_on(
            self.limited(cancel, deadline, load(io.client.clone()))
                .with_subscriber(self.0.dispatch.clone()),
        )
    }

    async fn limited<T>(
        &self,
        cancel: &Cancel,
        deadline: Instant,
        op: impl Future<Output = Result<T>>,
    ) -> Result<T> {
        async {
            self.active(cancel, deadline)?;
            let value = tokio::select! {
                biased;
                _ = self.0.closed.cancelled() => bail!("profile closed"),
                _ = cancel.cancelled() => bail!("navigation cancelled"),
                _ = tokio::time::sleep_until(deadline.into()) => bail!("navigation timed out"),
                result = op => result?
            };
            self.active(cancel, deadline)?;
            Ok(value)
        }
        .await
        .inspect_err(|_| {
            tracing::debug!(target: "pyv8c.network", cancelled = cancel.is_cancelled(), closed = self.0.closed.is_cancelled(), timed_out = Instant::now() >= deadline, "network.operation.failed");
        })
    }

    /// Host requests and document resources share the same per-hop decisions.
    pub fn request(
        &self,
        request: Request,
        deadline: Instant,
        cancel: &Cancel,
    ) -> Result<Response> {
        self.run(cancel, deadline, |client| {
            self.host_request(client, request)
        })
    }

    pub fn submit(
        &self,
        request: Request,
        deadline: Instant,
        cancel: Cancel,
        reply: impl FnOnce(Result<Response>) + Send + 'static,
    ) -> Result<()> {
        let session = self.clone();
        self.spawn(
            cancel,
            deadline,
            move |client| async move { session.host_request(client, request).await },
            reply,
        )
    }

    /// Deliver only a filtered response to a script. Host requests and
    /// navigations use the same HTTP loop but never borrow a script context.
    pub fn submit_fetch(
        &self,
        request: Request,
        policy: FetchOptions,
        deadline: Instant,
        cancel: Cancel,
        reply: impl FnOnce(Result<FetchResponse>) + Send + 'static,
    ) -> Result<()> {
        let session = self.clone();
        self.spawn(
            cancel,
            deadline,
            move |client| async move { session.fetch(&client, request, None, Some(policy)).await },
            reply,
        )
    }

    pub(crate) fn spawn<T, F>(
        &self,
        cancel: Cancel,
        deadline: Instant,
        load: impl FnOnce(Client) -> F,
        reply: impl FnOnce(Result<T>) + Send + 'static,
    ) -> Result<()>
    where
        T: Send + 'static,
        F: Future<Output = Result<T>> + Send + 'static,
    {
        self.active(&cancel, deadline)?;
        let lease = self.transport()?;
        let handle = lease.runtime().handle().clone();
        let session = self.clone();
        let operation = load(lease.client.clone());
        use tracing::{Instrument, instrument::WithSubscriber};
        let dispatch = self.0.dispatch.clone();
        let span = tracing::Span::current();
        handle.spawn(
            async move {
                let result = session.limited(&cancel, deadline, operation).await;
                reply(result);
                drop(lease);
            }
            .instrument(span)
            .with_subscriber(dispatch),
        );
        Ok(())
    }

    async fn host_request(&self, client: Client, request: Request) -> Result<Response> {
        Ok(self.fetch(&client, request, None, None).await?.response)
    }

    pub(crate) async fn get(
        &self,
        client: &Client,
        url: Url,
        document: Option<&Url>,
    ) -> Result<FetchResponse> {
        self.get_with_referer(client, url, document, None).await
    }

    pub(crate) async fn get_with_referer(
        &self,
        client: &Client,
        url: Url,
        document: Option<&Url>,
        referer: Option<&str>,
    ) -> Result<FetchResponse> {
        let mut headers = Vec::new();
        if let Some(referer) = referer.filter(|r| !r.is_empty()) {
            headers.push(("referer".into(), referer.to_owned()));
        }
        let request = Request {
            url: url.into(),
            method: "GET".into(),
            headers,
            ..Default::default()
        };
        self.fetch(client, request, document, None).await
    }

    pub(crate) async fn stylesheet(
        &self,
        client: &Client,
        url: String,
        document: &Url,
        cors: Option<&str>,
    ) -> Result<FetchResponse> {
        let options = FetchOptions::stylesheet(document.as_str(), cors)?;
        let request = Request {
            url,
            method: "GET".into(),
            headers: vec![("accept".into(), "text/css,*/*;q=0.1".into())],
            ..Default::default()
        };
        let result = self.fetch(client, request, None, Some(options)).await?;
        ensure!(
            (200..300).contains(&result.response.status),
            "stylesheet HTTP error"
        );
        if let Some((_, mime)) = result
            .response
            .headers
            .iter()
            .find(|(k, _)| k == "content-type")
        {
            let essence = mime
                .split(|&b| b == b';')
                .next()
                .unwrap_or_default()
                .trim_ascii();
            ensure!(
                essence.eq_ignore_ascii_case(b"text/css"),
                "not a CSS response"
            );
        }
        Ok(result)
    }

    async fn fetch(
        &self,
        client: &Client,
        request: Request,
        document: Option<&Url>,
        policy: Option<FetchOptions>,
    ) -> Result<FetchResponse> {
        use tracing::Instrument;
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let request_id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let span = tracing::debug_span!(target: "pyv8c.network", "request", request_id);
        async move {
            let started = Instant::now();
            let result = self
                .fetch_inner(client, request, document, policy, request_id)
                .await;
            match &result {
                Ok(response) => tracing::debug!(target: "pyv8c.network", status=response.response.status, bytes=response.response.body.len(), response_type=response.kind, elapsed_us=started.elapsed().as_micros() as u64, "network.request.finished"),
                Err(_) => tracing::trace!(target: "pyv8c.network", elapsed_us=started.elapsed().as_micros() as u64, "network.request.failed"),
            }
            result
        }
        .instrument(span)
        .await
    }

    async fn fetch_inner(
        &self,
        client: &Client,
        mut request: Request,
        document: Option<&Url>,
        mut policy: Option<FetchOptions>,
        request_id: u64,
    ) -> Result<FetchResponse> {
        request.validate()?;
        let started = Instant::now();
        tracing::debug!(target: "pyv8c.network", request_id, method = %request.method, url = %pyv8c_web::network::http::diagnostic_url(&request.url), "network.request.started");
        let mut url = Url::parse(&request.url)?;
        for hop in 0..=20 {
            ensure!(
                matches!(url.scheme(), "http" | "https")
                    && url.username().is_empty()
                    && url.password().is_none(),
                "invalid navigation URL"
            );
            let mut http_url = url.clone();
            http_url.set_fragment(None);
            let mut headers = request.headers.clone();
            for (name, value) in [
                ("user-agent", self.0.environment.user_agent()),
                ("accept-language", self.0.environment.accept_language()),
            ] {
                if !headers.iter().any(|(key, _)| key == name) {
                    headers.push((name.into(), value.into()));
                }
            }
            let (local, credentials) = if let Some(options) = &mut policy {
                options
                    .prepare(
                        client,
                        &http_url,
                        &request,
                        &mut headers,
                        self.0.hooks.as_ref(),
                    )
                    .await?;
                (options.same_site(&url), options.credentials())
            } else {
                (document.is_none_or(|doc| same_site(doc, &url)), true)
            };
            if credentials && let Some(cookie) = self.0.jar.header(&url, local, false) {
                headers.push(("cookie".into(), cookie));
            }
            let mut response = request
                .send(client, http_url.as_str(), headers, self.0.hooks.as_ref())
                .await?;
            let status = response.status().as_u16();
            tracing::trace!(target: "pyv8c.network", request_id, hop, status, elapsed_us = started.elapsed().as_micros() as u64, "network.response.headers");
            let headers = response.headers();
            if credentials {
                for value in headers.get_all(SET_COOKIE) {
                    if let Ok(line) = value.to_str() {
                        self.0.jar.store(&url, local, line);
                    }
                }
            }
            if let Some(options) = &policy {
                options.check(headers)?;
            }
            if matches!(status, 301 | 302 | 303 | 307 | 308)
                && let Some(location) = headers.get(LOCATION)
            {
                let mut next = url.join(location.to_str()?)?;
                if next.fragment().is_none() {
                    next.set_fragment(url.fragment());
                }
                if let Some(options) = &mut policy
                    && !options.redirect(&url, &next)?
                {
                    return Ok(FetchResponse::filtered(Some(http_url)));
                }
                tracing::debug!(target: "pyv8c.network", request_id, hop, status, url = %pyv8c_web::network::http::diagnostic_url(next.as_str()), "network.request.redirect");
                request.redirect(status, url.origin() != next.origin());
                url = next;
                continue;
            }
            if policy.as_ref().is_some_and(FetchOptions::filter_response) {
                return Ok(FetchResponse::filtered(None));
            }
            let mut remaining = 32usize * 1024 * 1024;
            let mut bytes = Vec::new();
            while let Some(frame) = response.frame().await {
                let frame = frame.map_err(|error| {
                    tracing::debug!(target: "pyv8c.network", timed_out=error.is_timeout(), "network.response.body_failed");
                    if error.is_timeout() {
                        anyhow::Error::new(error).context("timed out reading response body")
                    } else {
                        error.into()
                    }
                })?;
                if let Ok(chunk) = frame.into_data() {
                    remaining = remaining
                        .checked_sub(chunk.len())
                        .context("navigation body limit exceeded")?;
                    bytes.extend_from_slice(&chunk);
                }
            }
            let headers = if let Some(options) = &policy {
                options.filter(response.headers())
            } else {
                response
                    .headers()
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.as_bytes().to_vec()))
                    .collect()
            };
            let http1 = response.version() < http::Version::HTTP_2;
            let response = Response {
                url: if policy.is_some() { http_url } else { url }.into(),
                status,
                headers,
                body: bytes,
            };
            return Ok(FetchResponse::received(
                response,
                policy.as_ref(),
                hop > 0,
                http1,
            ));
        }
        bail!("too many redirects")
    }
}
