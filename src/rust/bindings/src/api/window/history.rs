//! Session history binding surface (`History.{length, state, pushState, replaceState, back, forward, go}`).
use crate::bridge::arguments::{Action, Arg, Input, Inputs, Return, Session};
use crate::bridge::commands;
use crate::bridge::resources::Command as ResourceCommand;
use pyv8c_web::dom::document::HistoryMode;
use pyv8c_web::network::http::resolve;
use pyv8c_web::runtime::events;
use pyv8c_web::runtime::history::{EntryTarget, SessionHistory};
use std::collections::{HashMap, VecDeque};

#[derive(Default)]
pub(crate) struct State {
    pub inner: SessionHistory,
    pub tasks: VecDeque<HistoryTask>,
    pub pending_top_nav: Option<u64>,
    pub top_window_name: (String, String),
    /// Fallback state for initial/replace/reload iframe documents not placed in joint history.
    pub frame_local: HashMap<u64, (Option<Vec<u8>>, u64, &'static str)>,
    next_local_token: u64,
}

pub(crate) enum HistoryTask {
    HashChange {
        realm: u32,
        old_url: String,
        new_url: String,
    },
    Traverse {
        realm: u32,
        delta: i32,
    },
}

impl State {
    pub(crate) fn alloc_local_token(&mut self) -> u64 {
        self.next_local_token = self
            .next_local_token
            .checked_add(1)
            .expect("local state token overflow");
        self.next_local_token
    }

    pub(crate) fn has_pending_task(&self, realm: u32) -> bool {
        self.tasks.iter().any(|t| match t {
            HistoryTask::HashChange { realm: r, .. } | HistoryTask::Traverse { realm: r, .. } => {
                *r == realm
            }
        })
    }

    pub(crate) fn set_top_window_name(&mut self, origin: &str, name: String) {
        if origin == "null" {
            self.top_window_name = (String::new(), String::new());
        } else {
            self.top_window_name = (origin.to_owned(), name);
        }
    }
}

pub(crate) fn signature(owner: &str, key: &str, action: Action) -> Option<Inputs> {
    match (owner, key, action) {
        ("History", "length" | "state", Action::Get) => Some(&[]),
        ("History", "back" | "forward", Action::Method) => Some(&[]),
        ("History", "go", Action::Method) => Some(&[Input::Optional(&Input::Long, Some("0"))]),
        ("History", "pushState" | "replaceState", Action::Method) => Some(&[
            Input::AnyNull,
            Input::Text,
            Input::Optional(&Input::Nullable(&Input::Text), Some("null")),
        ]),
        _ => None,
    }
}

fn to_i32(n: f64) -> i32 {
    if !n.is_finite() || n == 0.0 {
        0
    } else {
        n.trunc().rem_euclid(4_294_967_296.0) as u32 as i32
    }
}

pub(crate) fn execute(
    session: &mut Session,
    key: &str,
    _action: Action,
    receiver: u64,
    args: &[Arg<'_>],
) -> Option<Return> {
    let doc = *session.dom.graph.histories.get(&receiver)?;
    let Some(target_realm) = session.dom.loading.owner(doc) else {
        return Some(Return::Exception(
            "SecurityError",
            "Cannot access History of an inactive document",
        ));
    };
    match key {
        "length" => Some(Return::Number(session.history.inner.len() as f64)),
        "state" => {
            let (doc_id, entry_id) = session.dom.loading.document_history(target_realm)?;
            if let Some(entry) = session.history.inner.entry(entry_id) {
                return Some(match &entry.state {
                    Some(bytes) => Return::Serialized(bytes.clone(), entry.state_token),
                    None => Return::Null,
                });
            }
            if let Some((Some(bytes), token, _)) = session.history.frame_local.get(&doc_id) {
                return Some(Return::Serialized(bytes.clone(), *token));
            }
            Some(Return::Null)
        }
        "pushState" | "replaceState" => {
            let Arg::Serialized(bytes) = args.first()? else {
                return None;
            };
            let state_bytes = bytes.to_vec();
            let url_arg = match args.get(2) {
                Some(Arg::Text(u)) if !u.is_empty() => Some(String::from_utf16_lossy(u)),
                _ => None,
            };
            let doc_url = session.dom.tree.document_url(doc)?.to_owned();
            let doc_origin = session
                .dom
                .loading
                .serialized_origin(target_realm)?
                .to_owned();
            let new_url = if let Some(input) = url_arg {
                let base_uri = session.dom.tree.base_uri(doc);
                let Ok(resolved) = resolve(&input, Some(&base_uri)) else {
                    return Some(Return::Exception(
                        "SecurityError",
                        "Invalid history state URL",
                    ));
                };
                let resolved_str: String = resolved.into();
                if !SessionHistory::can_rewrite_url(&doc_url, &doc_origin, &resolved_str) {
                    return Some(Return::Exception(
                        "SecurityError",
                        "History state URL must have the same origin",
                    ));
                }
                resolved_str
            } else {
                doc_url.clone()
            };
            let (doc_id, entry_id) = session.dom.loading.document_history(target_realm)?;
            let parent = session.dom.loading.parent(target_realm);
            let is_top = parent.is_none();
            let target = match parent {
                None => EntryTarget::Top,
                Some((_, node)) => EntryTarget::Frame(node.key()),
            };
            session.dom.tree.set_document_url(doc, new_url.clone())?;
            if key == "pushState" {
                let new_entry_id = session.history.inner.push_state(
                    target,
                    doc_id,
                    entry_id,
                    new_url.clone(),
                    state_bytes,
                );
                session
                    .dom
                    .loading
                    .set_history_entry_id(target_realm, new_entry_id);
            } else if session
                .history
                .inner
                .replace_state(entry_id, new_url.clone(), state_bytes.clone())
                .is_none()
            {
                let token = session.history.alloc_local_token();
                let scroll = session
                    .history
                    .frame_local
                    .get(&doc_id)
                    .map_or("auto", |e| e.2);
                session
                    .history
                    .frame_local
                    .insert(doc_id, (Some(state_bytes), token, scroll));
            }
            if is_top && new_url != doc_url {
                let ticket = session.allocate_id();
                session
                    .dom
                    .loading
                    .outgoing
                    .push(ResourceCommand::url_sync(ticket, new_url));
            }
            Some(Return::Undefined)
        }
        "back" | "forward" | "go" => {
            let delta = match key {
                "back" => -1,
                "forward" => 1,
                "go" => match args.first() {
                    Some(Arg::Number(n)) => to_i32(*n),
                    _ => 0,
                },
                _ => return None,
            };
            if delta == 0 {
                let _ = session.reload_location(target_realm, doc);
            } else {
                session.history.tasks.push_back(HistoryTask::Traverse {
                    realm: target_realm,
                    delta,
                });
            }
            Some(Return::Undefined)
        }
        _ => None,
    }
}

impl Session {
    pub(crate) fn history_scroll_restoration(
        &self,
        doc: pyv8c_web::dom::tree::NodeId,
    ) -> &'static str {
        let Some(realm) = self.dom.loading.owner(doc) else {
            return "auto";
        };
        let Some((doc_id, entry_id)) = self.dom.loading.document_history(realm) else {
            return "auto";
        };
        if let Some(entry) = self.history.inner.entry(entry_id) {
            return entry.scroll_restoration;
        }
        self.history
            .frame_local
            .get(&doc_id)
            .map_or("auto", |e| e.2)
    }

    pub(crate) fn set_history_scroll_restoration(
        &mut self,
        doc: pyv8c_web::dom::tree::NodeId,
        mode: &'static str,
    ) {
        let Some(realm) = self.dom.loading.owner(doc) else {
            return;
        };
        let Some((doc_id, entry_id)) = self.dom.loading.document_history(realm) else {
            return;
        };
        if let Some(entry) = self.history.inner.entry_mut(entry_id) {
            entry.scroll_restoration = mode;
            return;
        }
        let entry = self
            .history
            .frame_local
            .entry(doc_id)
            .or_insert((None, 0, "auto"));
        entry.2 = mode;
    }

    pub(crate) fn history_retire_realm(&mut self, realm: u32) {
        if let Some((doc_id, _)) = self.dom.loading.document_history(realm) {
            self.history.frame_local.remove(&doc_id);
        }
        self.history.tasks.retain(|t| match t {
            HistoryTask::HashChange { realm: r, .. } | HistoryTask::Traverse { realm: r, .. } => {
                *r != realm
            }
        });
    }

    pub(crate) fn queue_popstate_sync(
        &mut self,
        realm: u32,
        doc_node: pyv8c_web::dom::tree::NodeId,
    ) {
        let Some((window_handle, doc_handle)) = self.timelines.get(&realm).and_then(|t| t.window)
        else {
            return;
        };
        let Some(history_out) = self.expose_history(doc_node, doc_handle) else {
            return;
        };
        let history_handle = history_out.handle;
        let history_brand = history_out.brand;
        let ts = self
            .timelines
            .get(&realm)
            .and_then(|t| t.clock.read("now"))
            .unwrap_or(0.0);
        let Some(pop_brand) = self.class_id("PopStateEvent") else {
            return;
        };
        let pop_kind: Vec<u16> = "popstate".encode_utf16().collect();
        let ev = events::pop_state_event(&pop_kind, false, false, false, ts, false);
        let ev_handle = self.insert(ev);
        self.objects.track_effects(ev_handle);
        self.effects.set_serialized_payload(ev_handle, None, 0);
        let cmds = vec![
            commands::create_cmd(history_brand, history_handle),
            commands::create_cmd(pop_brand, ev_handle),
            commands::store_serialized_cmd(ev_handle, 0, std::ptr::null()),
            commands::dispatch_event_cmd(window_handle, ev_handle),
        ];
        let task_id = self.effects.queue_task(realm, cmds);
        self.dom.loading.sync_effects.push_back((realm, task_id));
    }
}

pub(crate) fn take_task(session: &mut Session, realm: u32) -> Option<u64> {
    loop {
        let pos = session.history.tasks.iter().position(|t| match t {
            HistoryTask::HashChange { realm: r, .. } | HistoryTask::Traverse { realm: r, .. } => {
                *r == realm
            }
        })?;
        let task = session.history.tasks.remove(pos)?;
        match task {
            HistoryTask::HashChange {
                realm,
                old_url,
                new_url,
            } => {
                let (window_handle, _) = session.timelines.get(&realm)?.window?;
                let ts = session
                    .timelines
                    .get(&realm)
                    .and_then(|t| t.clock.read("now"))
                    .unwrap_or(0.0);
                let hc_brand = session.class_id("HashChangeEvent")?;
                let hc_kind: Vec<u16> = "hashchange".encode_utf16().collect();
                let ev = events::hash_change_event(
                    &hc_kind,
                    false,
                    false,
                    false,
                    ts,
                    old_url.encode_utf16().collect(),
                    new_url.encode_utf16().collect(),
                );
                let ev_handle = session.insert(ev);
                let cmds = vec![
                    commands::create_cmd(hc_brand, ev_handle),
                    commands::dispatch_event_cmd(window_handle, ev_handle),
                ];
                return Some(session.effects.queue_task(realm, cmds));
            }
            HistoryTask::Traverse { realm, delta } => {
                let Some(target_idx) = session.history.inner.resolve_delta(delta) else {
                    continue;
                };
                let (target_kind, target_doc_id, target_entry_id, target_url, target_referrer) = {
                    let Some(entry) = session.history.inner.entry_at(target_idx) else {
                        continue;
                    };
                    (
                        entry.target,
                        entry.document_id,
                        entry.id,
                        entry.url.clone(),
                        entry.referrer.clone(),
                    )
                };
                let Some(doc_node) = session.dom.loading.document_node(realm) else {
                    continue;
                };
                let Some((cur_doc_id, _)) = session.dom.loading.document_history(realm) else {
                    continue;
                };
                let cur_target = match session.dom.loading.parent(realm) {
                    None => EntryTarget::Top,
                    Some((_, node)) => EntryTarget::Frame(node.key()),
                };
                if target_kind == cur_target && target_doc_id == cur_doc_id {
                    let old_url = session
                        .dom
                        .tree
                        .document_url(doc_node)
                        .unwrap_or("")
                        .to_owned();
                    let hash_changed = SessionHistory::fragment_of(&old_url)
                        != SessionHistory::fragment_of(&target_url);
                    let (state_bytes, token) = {
                        let Some(entry) = session.history.inner.activate_same_doc(target_idx)
                        else {
                            continue;
                        };
                        (entry.state.clone(), entry.state_token)
                    };
                    session
                        .dom
                        .loading
                        .set_history_entry_id(realm, target_entry_id);
                    let _ = session
                        .dom
                        .tree
                        .set_document_url(doc_node, target_url.clone());
                    if matches!(target_kind, EntryTarget::Top) && target_url != old_url {
                        let ticket = session.allocate_id();
                        session
                            .dom
                            .loading
                            .outgoing
                            .push(ResourceCommand::url_sync(ticket, target_url.clone()));
                    }
                    let (window_handle, doc_handle) = session.timelines.get(&realm)?.window?;
                    let history_out = session.expose_history(doc_node, doc_handle)?;
                    let history_handle = history_out.handle;
                    let history_brand = history_out.brand;
                    let ts = session
                        .timelines
                        .get(&realm)
                        .and_then(|t| t.clock.read("now"))
                        .unwrap_or(0.0);
                    let pop_brand = session.class_id("PopStateEvent")?;
                    let pop_kind: Vec<u16> = "popstate".encode_utf16().collect();
                    let pop_ev = events::pop_state_event(&pop_kind, false, false, false, ts, false);
                    let pop_handle = session.insert(pop_ev);
                    session.objects.track_effects(pop_handle);
                    let cache_holder = if state_bytes.is_some() && token != 0 {
                        history_handle
                    } else {
                        0
                    };
                    let cache_key = if cache_holder != 0 {
                        c"state".as_ptr()
                    } else {
                        std::ptr::null()
                    };
                    session
                        .effects
                        .set_serialized_payload(pop_handle, state_bytes, token);
                    let mut cmds = vec![
                        commands::create_cmd(history_brand, history_handle),
                        commands::create_cmd(pop_brand, pop_handle),
                        commands::store_serialized_cmd(pop_handle, cache_holder, cache_key),
                        commands::dispatch_event_cmd(window_handle, pop_handle),
                    ];
                    if hash_changed {
                        let hc_brand = session.class_id("HashChangeEvent")?;
                        let hc_kind: Vec<u16> = "hashchange".encode_utf16().collect();
                        let hc_ev = events::hash_change_event(
                            &hc_kind,
                            false,
                            false,
                            false,
                            ts,
                            old_url.encode_utf16().collect(),
                            target_url.encode_utf16().collect(),
                        );
                        let hc_handle = session.insert(hc_ev);
                        cmds.push(commands::create_cmd(hc_brand, hc_handle));
                        cmds.push(commands::dispatch_event_cmd(window_handle, hc_handle));
                    }
                    return Some(session.effects.queue_task(realm, cmds));
                }
                match target_kind {
                    EntryTarget::Top => {
                        session.request_top_navigation(
                            target_url,
                            target_referrer,
                            HistoryMode::Traverse,
                            target_entry_id,
                        );
                        return None;
                    }
                    EntryTarget::Frame(frame_key) => {
                        let found = session.dom.loading.frame_by_key(frame_key);
                        if let Some((node, parent)) = found
                            && session.dom.tree.connected(node)
                        {
                            session.request_frame(
                                parent,
                                node,
                                target_url,
                                None,
                                target_referrer,
                                false,
                                HistoryMode::Traverse,
                            );
                            return None;
                        }
                        continue;
                    }
                }
            }
        }
    }
}
