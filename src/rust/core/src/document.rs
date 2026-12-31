//! Parse a detached snapshot only. The active document decides when to expose
//! each node and which resources to request; no JS or engine state travels here.
use crate::{Cancel, FetchResponse, Response, Session};
use anyhow::{Context, Result, ensure};
pub use pyv8c_web::dom::document::{HistoryMode, Node, Snapshot};
use scraper::Html;
use std::{ops::Deref, time::Instant};
use url::Url;

#[derive(Debug)]
pub struct Document {
    tree: Snapshot,
    pub status: u16,
}

/// Resource requested by a live, owner-side parser or DOM insertion.
pub enum DocumentResource {
    Script(String),
    Style { url: String, cors: Option<String> },
    Frame(String),
    Srcdoc(String),
}

impl Deref for Document {
    type Target = Snapshot;
    fn deref(&self) -> &Self::Target {
        &self.tree
    }
}

impl Document {
    pub fn initial_snapshot() -> Vec<u8> {
        serde_json::to_vec(&Snapshot::blank()).expect("initial document snapshot")
    }

    pub fn snapshot(&self) -> Vec<u8> {
        serde_json::to_vec(&self.tree).expect("plain data snapshot")
    }

    pub fn load(session: &Session, url: &str, deadline: Instant, cancel: &Cancel) -> Result<Self> {
        let url = Url::parse(url)?;
        session.run(cancel, deadline, |client| {
            Self::load_url(session, client, url, None)
        })
    }

    pub fn parse_url(url: &str) -> Result<String> {
        Ok(Url::parse(url)?.into())
    }

    pub fn submit(
        session: &Session,
        url: String,
        deadline: Instant,
        cancel: Cancel,
        reply: impl FnOnce(Result<Self>) + Send + 'static,
    ) -> Result<()> {
        Self::submit_navigation(
            session,
            url,
            String::new(),
            HistoryMode::Push,
            0,
            deadline,
            cancel,
            reply,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn submit_navigation(
        session: &Session,
        url: String,
        referrer: String,
        history_mode: HistoryMode,
        history_target_id: u64,
        deadline: Instant,
        cancel: Cancel,
        reply: impl FnOnce(Result<Self>) + Send + 'static,
    ) -> Result<()> {
        let url = Url::parse(&url)?;
        let profile = session.clone();
        session.spawn(
            cancel,
            deadline,
            move |client| async move {
                Self::load_url_with_meta(
                    &profile,
                    client,
                    url,
                    None,
                    referrer,
                    history_mode,
                    history_target_id,
                )
                .await
            },
            reply,
        )
    }

    pub fn submit_html(
        session: &Session,
        url: String,
        html: String,
        deadline: Instant,
        cancel: Cancel,
        reply: impl FnOnce(Result<Self>) + Send + 'static,
    ) -> Result<()> {
        let url: String = Url::parse(&url)?.into();
        session.spawn(
            cancel,
            deadline,
            move |_client| async move { Self::from_html(url, html, 200).await },
            reply,
        )
    }

    async fn load_url(
        session: &Session,
        client: wreq::Client,
        url: Url,
        parent: Option<&Url>,
    ) -> Result<Self> {
        Self::load_url_with_meta(
            session,
            client,
            url,
            parent,
            String::new(),
            HistoryMode::Push,
            0,
        )
        .await
    }

    async fn load_url_with_meta(
        session: &Session,
        client: wreq::Client,
        url: Url,
        parent: Option<&Url>,
        referrer: String,
        history_mode: HistoryMode,
        history_target_id: u64,
    ) -> Result<Self> {
        if url.as_str() == "about:blank" {
            let mut tree = Snapshot::blank();
            tree.initial = false;
            tree.referrer = referrer;
            tree.history_mode = history_mode;
            tree.history_target_id = history_target_id;
            return Ok(Self { tree, status: 200 });
        }
        let response = session
            .get_with_referer(
                &client,
                url,
                parent,
                (!referrer.is_empty()).then_some(referrer.as_str()),
            )
            .await?
            .response;
        let body = String::from_utf8(response.body)
            .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned());
        let mut doc = Self::from_html(response.url, body, response.status).await?;
        doc.tree.referrer = referrer;
        doc.tree.history_mode = history_mode;
        doc.tree.history_target_id = history_target_id;
        Ok(doc)
    }

    async fn from_html(url: String, body: String, status: u16) -> Result<Self> {
        // Keep large parses off the single Profile I/O worker.
        let mut tree = if body.len() <= 1024 {
            parse(&body)?
        } else {
            tokio::task::spawn_blocking(move || parse(&body)).await??
        };
        tree.url = url;
        Ok(Self { tree, status })
    }
}

impl Session {
    /// Classic scripts share the transport and cookies but do not expose
    /// response bytes to JS Fetch. Child documents use the top-level parser.
    pub fn submit_resource(
        &self,
        resource: DocumentResource,
        referrer: &str,
        deadline: Instant,
        cancel: Cancel,
        reply: impl FnOnce(Result<FetchResponse>) + Send + 'static,
    ) -> Result<()> {
        // A missing initiator means top-level navigation to the transport.
        // Never silently promote an invalid subresource referrer to that case.
        let parent = Url::parse(referrer)?;
        let profile = self.clone();
        self.spawn(
            cancel,
            deadline,
            move |client| async move {
                let document = match resource {
                    DocumentResource::Script(url) => {
                        return profile.get(&client, Url::parse(&url)?, Some(&parent)).await;
                    }
                    DocumentResource::Style { url, cors } => {
                        return profile
                            .stylesheet(&client, url, &parent, cors.as_deref())
                            .await;
                    }
                    DocumentResource::Frame(url) => {
                        Document::load_url(&profile, client, Url::parse(&url)?, Some(&parent))
                            .await?
                    }
                    DocumentResource::Srcdoc(html) => {
                        Document::from_html("about:srcdoc".into(), html, 200).await?
                    }
                };
                let body = document.snapshot();
                let response = Response {
                    url: document.tree.url,
                    status: document.status,
                    body,
                    ..Default::default()
                };
                Ok(FetchResponse::received(response, None, false, false))
            },
            reply,
        )
    }
}

fn parse(source: &str) -> Result<Snapshot> {
    let parsed = Html::parse_document(source);
    let mut nodes: Vec<Node> = Vec::new();
    let mut pending = vec![(parsed.tree.root(), None::<u32>)];
    let mut html = None;
    let mut head = None;
    let mut body = None;
    while let Some((element, parent)) = pending.pop() {
        let id = u32::try_from(nodes.len())?;
        ensure!(id < 1_000_000, "document node limit exceeded");
        let mut node = Node {
            parent,
            ..Default::default()
        };
        match element.value() {
            scraper::Node::Document => {
                node.kind = 9;
                node.name = "#document".into();
            }
            scraper::Node::Doctype(d) => {
                node.kind = 10;
                node.name = d.name().into();
            }
            scraper::Node::Element(e) => {
                node.kind = 1;
                if &*e.name.ns != "http://www.w3.org/1999/xhtml" {
                    node.namespace = e.name.ns.to_string();
                }
                node.name = e.name().to_owned();
                node.attrs = e
                    .attrs()
                    .map(|(k, v)| (k.to_owned(), v.to_owned()))
                    .collect();
                match e.name() {
                    "html" if parent == Some(0) => html = Some(id),
                    "head" if parent == html => head = Some(id),
                    "body" | "frameset" if parent == html => body = Some(id),
                    _ => {}
                }
            }
            scraper::Node::Text(s) => {
                node.kind = 3;
                node.name = "#text".into();
                node.text = s.to_string();
            }
            scraper::Node::Comment(s) => {
                node.kind = 8;
                node.name = "#comment".into();
                node.text = s.to_string();
            }
            scraper::Node::ProcessingInstruction(_) | scraper::Node::Fragment => continue,
        }
        if let Some(parent) = parent {
            nodes[parent as usize].children.push(id);
        }
        if node.name != "template" {
            pending.extend(element.children().rev().map(|child| (child, Some(id))));
        }
        nodes.push(node);
    }
    Ok(Snapshot {
        initial: false,
        nodes,
        html: html.context("missing html element")?,
        head: head.context("missing head element")?,
        body: body.context("missing body element")?,
        url: String::new(),
        referrer: String::new(),
        history_mode: HistoryMode::Push,
        history_target_id: 0,
    })
}
