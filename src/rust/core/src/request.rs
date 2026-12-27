//! Profile transport inputs. A hook owns no engine state, only a borrowed
//! request snapshot for one hop. The result is subject to normal HTTP policy.
use anyhow::{Context, Result, bail, ensure};
use http::{HeaderName, HeaderValue, Method, Uri};
use std::sync::{Arc, Mutex, mpsc};
use tokio::sync::oneshot;
use wreq::Client;

#[derive(Debug, Default)]
pub struct Request {
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

#[derive(Debug, Default, Clone)]
pub struct Response {
    pub url: String,
    pub status: u16,
    pub headers: Vec<(String, Vec<u8>)>,
    pub body: Vec<u8>,
}

pub type Hook = Arc<dyn Fn(&Request) -> Result<Option<Response>> + Send + Sync>;

struct Work {
    request: Request,
    dispatch: tracing::Dispatch,
    span: tracing::Span,
    sender: oneshot::Sender<Result<Option<Response>>>,
}

/// Bounded, dedicated workers: an arbitrary host callback cannot block the
/// owner or a Tokio driver. Dropping the receiver revokes queued and late work.
pub(crate) struct Hooks(Mutex<Option<mpsc::SyncSender<Work>>>);

impl Hooks {
    pub(crate) fn new(interceptor: Option<Hook>, loader: Option<Hook>) -> Result<Option<Self>> {
        let chain: Vec<_> = [("interceptor", interceptor), ("loader", loader)]
            .into_iter()
            .filter_map(|(name, hook)| hook.map(|hook| (name, hook)))
            .collect();
        if chain.is_empty() {
            return Ok(None);
        }
        let (sender, receiver) = mpsc::sync_channel::<Work>(64);
        let queue = Arc::new(Mutex::new(receiver));
        for index in 0..2 {
            let chain = chain.clone();
            let queue = queue.clone();
            std::thread::Builder::new()
                .name(format!("pyv8c-loader-{index}"))
                .spawn(move || {
                    loop {
                        let item = queue.lock().unwrap_or_else(|e| e.into_inner()).recv();
                        let Ok(Work { request, sender, dispatch, span }) = item else {
                            break;
                        };
                        let _dispatch = tracing::dispatcher::set_default(&dispatch);
                        let _span = span.enter();
                        let mut out = Ok(None);
                        for (kind, hook) in &chain {
                            if sender.is_closed() {
                                tracing::debug!(target: "pyv8c.network", kind, "network.hook.cancelled_before_start");
                                break;
                            }
                            let started = std::time::Instant::now();
                            tracing::trace!(target: "pyv8c.network", kind, url = %pyv8c_web::network::http::diagnostic_url(&request.url), "network.hook.started");
                            out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                hook(&request)
                            }))
                            .unwrap_or_else(|_| Err(anyhow::anyhow!("network callback panicked")));
                            if out.is_err() {
                                tracing::debug!(target: "pyv8c.network", kind, elapsed_us = started.elapsed().as_micros() as u64, "network.hook.failed");
                            } else {
                                tracing::trace!(target: "pyv8c.network", kind, supplied = matches!(out, Ok(Some(_))), elapsed_us = started.elapsed().as_micros() as u64, "network.hook.finished");
                            }
                            if !matches!(out, Ok(None)) {
                                break;
                            }
                        }
                        if sender.send(out).is_err() {
                            tracing::debug!(target: "pyv8c.network", "network.hook.late_result_discarded");
                        }
                    }
                })?;
        }
        Ok(Some(Self(Mutex::new(Some(sender)))))
    }

    pub(crate) fn close(&self) {
        // Disconnect idle workers even if Python retains a closed Profile.
        self.0.lock().unwrap_or_else(|e| e.into_inner()).take();
    }

    async fn dispatch(&self, request: Request) -> Result<Option<wreq::Response>> {
        let (sender, reply) = oneshot::channel();
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .context("profile closed")?
            .try_send(Work {
                request,
                sender,
                dispatch: tracing::dispatcher::get_default(Clone::clone),
                span: tracing::Span::current(),
            })
            .map_err(|_| anyhow::anyhow!("network callback queue unavailable"))?;
        let Some(result) = reply.await.context("network callback closed")?? else {
            return Ok(None);
        };
        ensure!((200..=599).contains(&result.status), "invalid HTTP status");
        let mut response = http::Response::builder().status(result.status);
        for (name, value) in result.headers {
            response = response.header(name, value);
        }
        Ok(Some(response.body(result.body)?.into()))
    }
}

impl Request {
    pub(crate) fn validate(&mut self) -> Result<()> {
        ensure!(!self.url.contains(['\r', '\n', '\0']), "invalid URL");
        let upper = self.method.to_ascii_uppercase();
        match upper.as_str() {
            "CONNECT" | "TRACE" | "TRACK" => bail!("forbidden HTTP method"),
            "GET" | "HEAD" | "POST" | "PUT" | "DELETE" | "OPTIONS" => self.method = upper,
            _ => {
                Method::from_bytes(self.method.as_bytes())?;
            }
        }
        ensure!(
            !matches!(self.method.as_str(), "GET" | "HEAD") || self.body.is_empty(),
            "GET or HEAD cannot have a request body"
        );
        for (key, value) in &mut self.headers {
            key.make_ascii_lowercase();
            HeaderName::from_bytes(key.as_bytes())?;
            HeaderValue::from_str(value)?;
            ensure!(
                !matches!(
                    key.as_str(),
                    "host"
                        | "connection"
                        | "upgrade"
                        | "transfer-encoding"
                        | "content-length"
                        | "proxy-authorization"
                        | "te"
                        | "trailer"
                        | "keep-alive"
                        | "cookie"
                        | "origin"
                ),
                "restricted HTTP header: {key}"
            );
        }
        Ok(())
    }

    pub(crate) fn redirect(&mut self, status: u16, cross_origin: bool) {
        if (matches!(status, 301 | 302) && self.method == "POST")
            || (status == 303 && !matches!(self.method.as_str(), "GET" | "HEAD"))
        {
            self.method = "GET".into();
            self.body.clear();
            self.headers.retain(|(name, _)| {
                !matches!(
                    name.as_str(),
                    "content-type" | "content-encoding" | "content-language" | "content-location"
                )
            });
        }
        if cross_origin {
            self.headers.retain(|(name, _)| name != "authorization");
        }
    }

    pub(crate) async fn send(
        &self,
        client: &Client,
        url: &str,
        headers: Vec<(String, String)>,
        hooks: Option<&Hooks>,
    ) -> Result<wreq::Response> {
        if let Some(hooks) = hooks
            && let Some(supplied) = hooks
                .dispatch(Request {
                    url: url.into(),
                    method: self.method.clone(),
                    headers: headers.clone(),
                    body: self.body.clone(),
                })
                .await?
        {
            return Ok(supplied);
        }
        let mut request = client.request(
            Method::from_bytes(self.method.as_bytes())?,
            url.parse::<Uri>()?,
        );
        for (key, value) in headers {
            request = request.header(key, value);
        }
        if !self.body.is_empty() {
            request = request.body(self.body.clone());
        }
        request.send().await.map_err(|error| {
            let phase = match (error.is_timeout(), error.is_connect()) {
                (true, true) => "connection timed out",
                (true, false) => "timed out waiting for response headers",
                (false, true) => "connection failed",
                (false, false) => "request failed",
            };
            tracing::debug!(target: "pyv8c.network", phase, "network.request.send_failed");
            anyhow::Error::new(error).context(format!("{} {url}: {phase}", self.method))
        })
    }
}
