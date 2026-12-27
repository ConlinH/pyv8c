//! A navigation keeps the same operation ticket and absolute deadline across
//! HTTP, engine commit, parser tasks, load barriers and the final callbacks.
use super::{Error, Job, LoadState, Operation, OperationId, Owner, Reply, State, Work};
use crate::engine::{DocumentMeta, Session};
use pyv8c_core::{Cancel, Document};
use std::{sync::Arc, time::Instant};

pub(crate) struct Load {
    pub id: OperationId,
    pub deadline: Instant,
    pub url: String,
    pub wait_until: LoadState,
}

impl Load {
    pub fn commit(
        session: &Session,
        id: OperationId,
        doc: Document,
        cancel: &Cancel,
        started: Instant,
        deadline: Instant,
        wait_until: LoadState,
    ) -> Result<(DocumentMeta, Self), Error> {
        tracing::debug!(operation_id=id.0,url=%pyv8c_core::diagnostic_url(&doc.url), "navigation.commit.started");
        let snapshot = doc.snapshot();
        if cancel.is_cancelled() {
            return Err(Error::Closed);
        }
        if Instant::now() >= deadline {
            return Err(Error::Timeout);
        }
        let meta = session
            .commit_meta(&snapshot, started.elapsed())
            .map_err(Error::Failed)?;
        tracing::debug!(operation_id = id.0, "navigation.document.committed");
        let url = meta.url.clone();
        Ok((
            meta,
            Self {
                id,
                deadline,
                url,
                wait_until,
            },
        ))
    }
}

enum DocumentSource {
    Url(String),
    Html(String, String),
}

impl Owner {
    pub fn goto(&self, url: &str, deadline: Instant, wait_until: LoadState) -> Reply {
        self.submit_navigation(url.to_owned(), deadline, wait_until)?
            .result_ref(None)
            .cloned()
    }
    pub fn set_content(
        &self,
        html: String,
        url: String,
        deadline: Instant,
        wait_until: LoadState,
    ) -> Result<(), Error> {
        self.submit_content(html, url, deadline, wait_until)?
            .result_ref(None)
            .map(|_| ())
    }
    pub fn submit_navigation(
        &self,
        url: String,
        deadline: Instant,
        wait_until: LoadState,
    ) -> Result<Operation, Error> {
        let target = Document::parse_url(&url).map_err(|error| Error::Failed(error.to_string()))?;
        self.submit_document(DocumentSource::Url(target), deadline, wait_until)
    }
    pub fn submit_content(
        &self,
        html: String,
        url: String,
        deadline: Instant,
        wait_until: LoadState,
    ) -> Result<Operation, Error> {
        let target = Document::parse_url(&url).map_err(|error| Error::Failed(error.to_string()))?;
        self.submit_document(DocumentSource::Html(html, target), deadline, wait_until)
    }
    fn submit_document(
        &self,
        source: DocumentSource,
        deadline: Instant,
        wait_until: LoadState,
    ) -> Result<Operation, Error> {
        let url = match &source {
            DocumentSource::Url(url) | DocumentSource::Html(_, url) => url.clone(),
        };
        let started = Instant::now();
        let cancel = Cancel::new();
        let mut state = self.state.lock().unwrap();
        let op = self.reserve(&mut state, Some(deadline))?;
        let old = state.cancel_navigation();
        let id = op.id;
        state.navigation = Some((id, cancel.clone()));
        drop(state);
        let replaced = old.is_some();
        if let Some(old) = old {
            old.complete(Err(Error::Closed));
        }
        // Network completion only enqueues a commit. All calls to the engine
        // and their completion notifications remain on the owning thread.
        let weak = Arc::downgrade(&self.state);
        let token = cancel.clone();
        let dispatch = self.network.log_dispatch();
        tracing::dispatcher::with_default(
            &dispatch,
            || tracing::debug!(operation_id=id.0,url=%pyv8c_core::diagnostic_url(&url),replaced, "navigation.started"),
        );
        let finish = move |result: Result<Document, String>| {
            let Some(shared) = weak.upgrade() else {
                return;
            };
            let state = shared.lock().unwrap();
            if !state.current(id) {
                drop(state);
                tracing::debug!(operation_id = id.0, "navigation.result.discarded");
                return;
            }
            let error = match result {
                _ if Instant::now() >= deadline => Error::Timeout,
                Err(error) => Error::Failed(error),
                Ok(document) => {
                    let job = Job {
                        id,
                        work: Work::Commit(Box::new(document), token, started, wait_until),
                        deadline: Some(deadline),
                    };
                    if state.send_job(job) {
                        return;
                    }
                    Error::Closed
                }
            };
            drop(state);
            State::abort(&shared, id, error);
        };
        let submission = tracing::dispatcher::with_default(&dispatch, || {
            let span = tracing::debug_span!("navigation", operation_id = id.0);
            let _span = span.enter();
            match source {
                DocumentSource::Url(target) => {
                    Document::submit(&self.network, target, deadline, cancel, move |result| {
                        finish(result.map_err(|error| error.to_string()));
                    })
                }
                DocumentSource::Html(html, target) => Document::submit_html(
                    &self.network,
                    target,
                    html,
                    deadline,
                    cancel,
                    move |result| {
                        finish(result.map_err(|error| error.to_string()));
                    },
                ),
            }
        });
        if let Err(error) = submission {
            let cause = if Instant::now() >= deadline {
                Error::Timeout
            } else {
                Error::Failed(error.to_string())
            };
            op.abort(cause);
        }
        Ok(op)
    }
}
