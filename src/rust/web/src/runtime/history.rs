//! Pure Rust session history state machine for top-level and child frames.
//! No V8 handles or network I/O cross into this module.
use crate::dom::document::HistoryMode;
use url::Url;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryTarget {
    Top,
    Frame(u64),
}

#[derive(Clone, Debug)]
pub struct HistoryEntry {
    pub id: u64,
    pub document_id: u64,
    pub target: EntryTarget,
    pub url: String,
    pub referrer: String,
    /// `None` represents the default JS `null` (initial / fragment navigation).
    /// `Some(bytes)` stores structured-clone bytes produced by `CloneEncode`.
    pub state: Option<Vec<u8>>,
    /// Monotonic non-zero cache token for `History.state` identity caching.
    pub state_token: u64,
    pub scroll_restoration: &'static str,
    pub is_initial_blank: bool,
}

#[derive(Debug, Default)]
pub struct SessionHistory {
    entries: Vec<HistoryEntry>,
    current: usize,
    next_entry_id: u64,
    next_doc_id: u64,
    next_state_token: u64,
}

impl SessionHistory {
    fn alloc_entry_id(&mut self) -> u64 {
        self.next_entry_id = self
            .next_entry_id
            .checked_add(1)
            .expect("entry id overflow");
        self.next_entry_id
    }

    fn alloc_doc_id(&mut self) -> u64 {
        self.next_doc_id = self.next_doc_id.checked_add(1).expect("doc id overflow");
        self.next_doc_id
    }

    fn alloc_state_token(&mut self) -> u64 {
        self.next_state_token = self
            .next_state_token
            .checked_add(1)
            .expect("state token overflow");
        self.next_state_token
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn current_index(&self) -> usize {
        self.current
    }

    pub fn current_entry(&self) -> Option<&HistoryEntry> {
        self.entries.get(self.current)
    }

    pub fn entry(&self, id: u64) -> Option<&HistoryEntry> {
        self.entries.iter().find(|e| e.id == id)
    }

    pub fn entry_mut(&mut self, id: u64) -> Option<&mut HistoryEntry> {
        self.entries.iter_mut().find(|e| e.id == id)
    }

    pub fn entry_at(&self, index: usize) -> Option<&HistoryEntry> {
        self.entries.get(index)
    }

    pub fn reset_initial_blank(&mut self, url: String) -> (u64, u64) {
        self.entries.clear();
        let id = self.alloc_entry_id();
        let doc_id = self.alloc_doc_id();
        self.entries.push(HistoryEntry {
            id,
            document_id: doc_id,
            target: EntryTarget::Top,
            url,
            referrer: String::new(),
            state: None,
            state_token: 0,
            scroll_restoration: "auto",
            is_initial_blank: true,
        });
        self.current = 0;
        (doc_id, id)
    }

    pub fn commit_top(
        &mut self,
        url: String,
        referrer: String,
        mode: HistoryMode,
        target_entry_id: u64,
    ) -> (u64, u64) {
        let doc_id = self.alloc_doc_id();
        if self.entries.is_empty() {
            let id = self.alloc_entry_id();
            self.entries.push(HistoryEntry {
                id,
                document_id: doc_id,
                target: EntryTarget::Top,
                url,
                referrer,
                state: None,
                state_token: 0,
                scroll_restoration: "auto",
                is_initial_blank: false,
            });
            self.current = 0;
            return (doc_id, id);
        }
        match mode {
            HistoryMode::Traverse => {
                if let Some(idx) = self.entries.iter().position(|e| e.id == target_entry_id) {
                    let token = if self.entries[idx].state.is_some() {
                        self.alloc_state_token()
                    } else {
                        0
                    };
                    let entry = &mut self.entries[idx];
                    entry.document_id = doc_id;
                    entry.url = url;
                    entry.state_token = token;
                    entry.is_initial_blank = false;
                    let id = entry.id;
                    self.current = idx;
                    return (doc_id, id);
                }
                self.replace_current_top(doc_id, url, referrer)
            }
            HistoryMode::Reload => {
                let token = if self.entries[self.current].state.is_some() {
                    self.alloc_state_token()
                } else {
                    0
                };
                let entry = &mut self.entries[self.current];
                entry.document_id = doc_id;
                entry.url = url;
                entry.referrer = referrer;
                entry.state_token = token;
                entry.is_initial_blank = false;
                (doc_id, entry.id)
            }
            HistoryMode::Replace => self.replace_current_top(doc_id, url, referrer),
            HistoryMode::Push => {
                if self.entries.len() == 1 && self.current == 0 && self.entries[0].is_initial_blank
                {
                    return self.replace_current_top(doc_id, url, referrer);
                }
                self.entries.truncate(self.current + 1);
                let id = self.alloc_entry_id();
                self.entries.push(HistoryEntry {
                    id,
                    document_id: doc_id,
                    target: EntryTarget::Top,
                    url,
                    referrer,
                    state: None,
                    state_token: 0,
                    scroll_restoration: "auto",
                    is_initial_blank: false,
                });
                self.current = self.entries.len() - 1;
                (doc_id, id)
            }
        }
    }

    fn replace_current_top(&mut self, doc_id: u64, url: String, referrer: String) -> (u64, u64) {
        let entry = &mut self.entries[self.current];
        entry.document_id = doc_id;
        entry.target = EntryTarget::Top;
        entry.url = url;
        entry.referrer = referrer;
        entry.state = None;
        entry.state_token = 0;
        entry.scroll_restoration = "auto";
        entry.is_initial_blank = false;
        (doc_id, entry.id)
    }

    pub fn commit_frame(
        &mut self,
        frame_key: u64,
        url: String,
        referrer: String,
        push: bool,
    ) -> (u64, u64) {
        let doc_id = self.alloc_doc_id();
        if push && !self.entries.is_empty() {
            self.entries.truncate(self.current + 1);
            let id = self.alloc_entry_id();
            self.entries.push(HistoryEntry {
                id,
                document_id: doc_id,
                target: EntryTarget::Frame(frame_key),
                url,
                referrer,
                state: None,
                state_token: 0,
                scroll_restoration: "auto",
                is_initial_blank: false,
            });
            self.current = self.entries.len() - 1;
            return (doc_id, id);
        }
        let id = self.alloc_entry_id();
        // Initial or replace/reload iframe loads keep the joint history length intact.
        // Return a fresh entry id that is stored locally on the frame document; if
        // pushState/replaceState runs later, replace_state falls back cleanly if absent.
        (doc_id, id)
    }

    pub fn push_state(
        &mut self,
        target: EntryTarget,
        doc_id: u64,
        active_entry_id: u64,
        url: String,
        state_bytes: Vec<u8>,
    ) -> u64 {
        let (scroll_restoration, referrer) = self
            .entry(active_entry_id)
            .or_else(|| self.current_entry())
            .map(|e| (e.scroll_restoration, e.referrer.clone()))
            .unwrap_or(("auto", String::new()));
        let token = self.alloc_state_token();
        let id = self.alloc_entry_id();
        if !self.entries.is_empty() {
            self.entries.truncate(self.current + 1);
        }
        self.entries.push(HistoryEntry {
            id,
            document_id: doc_id,
            target,
            url,
            referrer,
            state: Some(state_bytes),
            state_token: token,
            scroll_restoration,
            is_initial_blank: false,
        });
        self.current = self.entries.len() - 1;
        id
    }

    pub fn replace_state(
        &mut self,
        active_entry_id: u64,
        url: String,
        state_bytes: Vec<u8>,
    ) -> Option<u64> {
        let token = self.alloc_state_token();
        let entry = self.entry_mut(active_entry_id)?;
        entry.url = url;
        entry.state = Some(state_bytes);
        entry.state_token = token;
        entry.is_initial_blank = false;
        Some(entry.id)
    }

    pub fn fragment_navigate(
        &mut self,
        target: EntryTarget,
        doc_id: u64,
        active_entry_id: u64,
        url: String,
        push: bool,
    ) -> u64 {
        if !push && let Some(entry) = self.entry_mut(active_entry_id) {
            entry.url = url;
            entry.state = None;
            entry.state_token = 0;
            entry.is_initial_blank = false;
            return entry.id;
        }
        let (scroll_restoration, referrer) = self
            .entry(active_entry_id)
            .or_else(|| self.current_entry())
            .map(|e| (e.scroll_restoration, e.referrer.clone()))
            .unwrap_or(("auto", String::new()));
        let id = self.alloc_entry_id();
        if push && !self.entries.is_empty() {
            self.entries.truncate(self.current + 1);
        }
        self.entries.push(HistoryEntry {
            id,
            document_id: doc_id,
            target,
            url,
            referrer,
            state: None,
            state_token: 0,
            scroll_restoration,
            is_initial_blank: false,
        });
        self.current = self.entries.len() - 1;
        id
    }

    pub fn resolve_delta(&self, delta: i32) -> Option<usize> {
        let target = i64::try_from(self.current).ok()? + i64::from(delta);
        if target < 0 || target >= self.entries.len() as i64 {
            return None;
        }
        Some(target as usize)
    }

    pub fn activate_same_doc(&mut self, index: usize) -> Option<&HistoryEntry> {
        if index >= self.entries.len() {
            return None;
        }
        let has_state = self.entries[index].state.is_some();
        let token = if has_state {
            self.alloc_state_token()
        } else {
            0
        };
        let entry = &mut self.entries[index];
        entry.state_token = token;
        self.current = index;
        Some(entry)
    }

    /// WHATWG HTML "can have its URL rewritten" check for History pushState/replaceState.
    pub fn can_rewrite_url(doc_url: &str, doc_origin: &str, target_url: &str) -> bool {
        let (Ok(doc), Ok(target)) = (Url::parse(doc_url), Url::parse(target_url)) else {
            return false;
        };
        if doc.scheme() != target.scheme()
            || doc.host() != target.host()
            || doc.port_or_known_default() != target.port_or_known_default()
            || doc.username() != target.username()
            || doc.password() != target.password()
        {
            return false;
        }
        if matches!(target.scheme(), "http" | "https") && doc_origin != "null" {
            return target.origin().ascii_serialization() == doc_origin;
        }
        // Non-http(s) (e.g. about:blank) or opaque origins only allow fragment changes.
        doc.path() == target.path() && doc.query() == target.query()
    }

    /// True when `new_url` differs from `old_url` only by its fragment (and has a fragment).
    pub fn same_document_fragment(old_url: &str, new_url: &str) -> bool {
        let (Ok(mut old), Ok(mut new)) = (Url::parse(old_url), Url::parse(new_url)) else {
            return false;
        };
        if new.fragment().is_none() {
            return false;
        }
        old.set_fragment(None);
        new.set_fragment(None);
        old == new
    }

    pub fn strip_fragment(url: &str) -> String {
        match Url::parse(url) {
            Ok(mut parsed) => {
                parsed.set_fragment(None);
                parsed.into()
            }
            Err(_) => url.split('#').next().unwrap_or(url).to_owned(),
        }
    }

    pub fn effective_referrer(referrer: &str, target: &str) -> String {
        let (Ok(mut src), Ok(dst)) = (Url::parse(referrer), Url::parse(target)) else {
            return String::new();
        };
        if !matches!(src.scheme(), "http" | "https") {
            return String::new();
        }
        if src.scheme() == "https" && dst.scheme() == "http" {
            return String::new();
        }
        src.set_fragment(None);
        src.into()
    }

    pub fn fragment_of(url: &str) -> Option<String> {
        Url::parse(url).ok()?.fragment().map(str::to_owned)
    }

    pub fn set_location_hash(current: &str, value: &str) -> Option<(String, bool)> {
        let mut parsed = Url::parse(current).ok()?;
        let stripped = value.strip_prefix('#').unwrap_or(value);
        let old_frag = parsed.fragment().unwrap_or("").to_owned();
        if stripped.is_empty() {
            if old_frag.is_empty() {
                return Some((current.to_owned(), false));
            }
            parsed.set_fragment(Some(""));
            return Some((parsed.into(), true));
        }
        url::quirks::set_hash(&mut parsed, value);
        let new_frag = parsed.fragment().unwrap_or("");
        if old_frag == new_frag {
            return Some((current.to_owned(), false));
        }
        Some((parsed.into(), true))
    }

    pub fn set_location_component(
        current: &str,
        key: &str,
        value: &str,
    ) -> Result<String, &'static str> {
        let mut parsed = Url::parse(current).map_err(|_| "Invalid URL")?;
        match key {
            "protocol" => {
                let candidate = value.strip_suffix(':').unwrap_or(value);
                if candidate.is_empty()
                    || !candidate.as_bytes()[0].is_ascii_alphabetic()
                    || !candidate
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
                {
                    return Err("Invalid protocol");
                }
                url::quirks::set_protocol(&mut parsed, value).map_err(|_| "Invalid protocol")?;
            }
            "host" => {
                let _ = url::quirks::set_host(&mut parsed, value);
            }
            "hostname" => {
                let _ = url::quirks::set_hostname(&mut parsed, value);
            }
            "port" => {
                let _ = url::quirks::set_port(&mut parsed, value);
            }
            "pathname" => url::quirks::set_pathname(&mut parsed, value),
            "search" => url::quirks::set_search(&mut parsed, value),
            _ => return Err("Invalid location component"),
        }
        Ok(parsed.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_blank_is_replaced_then_navigations_push_and_truncate() {
        let mut h = SessionHistory::default();
        let (d0, e0) = h.reset_initial_blank("about:blank".into());
        assert_eq!(h.len(), 1);
        assert_eq!(h.entry(e0).unwrap().document_id, d0);

        let (d1, e1) = h.commit_top(
            "http://example.test/a".into(),
            String::new(),
            HistoryMode::Push,
            0,
        );
        assert_eq!(h.len(), 1);
        assert_ne!(d1, d0);
        assert_eq!(h.entry(e1).unwrap().url, "http://example.test/a");

        let (_d2, e2) = h.commit_top(
            "http://example.test/b".into(),
            "http://example.test/a".into(),
            HistoryMode::Push,
            0,
        );
        assert_eq!(h.len(), 2);
        assert_eq!(h.current_index(), 1);

        let s1 = vec![1, 2, 3];
        let e3 = h.push_state(
            EntryTarget::Top,
            d1,
            e2,
            "http://example.test/b#1".into(),
            s1.clone(),
        );
        assert_eq!(h.len(), 3);
        let tok1 = h.entry(e3).unwrap().state_token;
        assert!(tok1 > 0);

        // Navigate back to e2 and push -> truncates e3.
        assert_eq!(h.resolve_delta(-1), Some(1));
        assert_eq!(h.resolve_delta(-2), Some(0));
        assert_eq!(h.resolve_delta(-3), None);
        assert_eq!(h.resolve_delta(2), None);
        h.activate_same_doc(1);
        let e4 = h.fragment_navigate(
            EntryTarget::Top,
            d1,
            e2,
            "http://example.test/b#2".into(),
            true,
        );
        assert_eq!(h.len(), 3);
        assert!(h.entry(e3).is_none());
        assert!(h.entry(e4).unwrap().state.is_none());
        assert_eq!(h.entry(e4).unwrap().state_token, 0);
        let _ = e1;
    }

    #[test]
    fn scroll_restoration_reload_and_traverse_preserve_state() {
        let mut h = SessionHistory::default();
        h.reset_initial_blank("about:blank".into());
        let (d1, e1) = h.commit_top(
            "http://example.test/1".into(),
            String::new(),
            HistoryMode::Push,
            0,
        );
        h.entry_mut(e1).unwrap().scroll_restoration = "manual";
        h.replace_state(e1, "http://example.test/1".into(), vec![9]);
        let t1 = h.entry(e1).unwrap().state_token;

        let e2 = h.push_state(
            EntryTarget::Top,
            d1,
            e1,
            "http://example.test/1#2".into(),
            vec![8],
        );
        assert_eq!(h.entry(e2).unwrap().scroll_restoration, "manual");
        h.entry_mut(e2).unwrap().scroll_restoration = "auto";

        let (d_reload, e_reload) = h.commit_top(
            "http://example.test/1#2".into(),
            "http://example.test/1".into(),
            HistoryMode::Reload,
            0,
        );
        assert_eq!(e_reload, e2);
        assert_ne!(d_reload, d1);
        assert_eq!(h.entry(e2).unwrap().referrer, "http://example.test/1");
        assert_eq!(h.entry(e2).unwrap().state.as_deref(), Some(&[8][..]));
        assert_eq!(h.entry(e2).unwrap().scroll_restoration, "auto");

        let (_d_trav, e_trav) = h.commit_top(
            "http://example.test/1".into(),
            String::new(),
            HistoryMode::Traverse,
            e1,
        );
        assert_eq!(e_trav, e1);
        assert_eq!(h.entry(e1).unwrap().scroll_restoration, "manual");
        assert_eq!(h.entry(e1).unwrap().state.as_deref(), Some(&[9][..]));
        assert!(h.entry(e1).unwrap().state_token > t1);
    }

    #[test]
    fn url_rewrite_fragment_and_referrer_rules() {
        assert!(SessionHistory::can_rewrite_url(
            "http://127.0.0.1:8080/a",
            "http://127.0.0.1:8080",
            "http://127.0.0.1:8080/b?q=1#h"
        ));
        assert!(!SessionHistory::can_rewrite_url(
            "http://127.0.0.1:8080/a",
            "http://127.0.0.1:8080",
            "http://127.0.0.1:9090/a"
        ));
        assert!(!SessionHistory::can_rewrite_url(
            "http://127.0.0.1:8080/a",
            "http://127.0.0.1:8080",
            "https://127.0.0.1:8080/a"
        ));
        assert!(SessionHistory::can_rewrite_url(
            "about:blank",
            "null",
            "about:blank#x"
        ));
        assert!(!SessionHistory::can_rewrite_url(
            "about:blank",
            "null",
            "http://127.0.0.1/x"
        ));
        assert!(SessionHistory::can_rewrite_url(
            "http://127.0.0.1/a?x=1",
            "null",
            "http://127.0.0.1/a?x=1#f"
        ));
        assert!(!SessionHistory::can_rewrite_url(
            "http://127.0.0.1/a?x=1",
            "null",
            "http://127.0.0.1/b"
        ));

        assert!(SessionHistory::same_document_fragment(
            "http://127.0.0.1/a",
            "http://127.0.0.1/a#x"
        ));
        assert!(SessionHistory::same_document_fragment(
            "http://127.0.0.1/a#x",
            "http://127.0.0.1/a#"
        ));
        assert!(!SessionHistory::same_document_fragment(
            "http://127.0.0.1/a#x",
            "http://127.0.0.1/a"
        ));
        assert_eq!(
            SessionHistory::effective_referrer("http://127.0.0.1/a#sec", "http://127.0.0.1/b"),
            "http://127.0.0.1/a"
        );
        assert_eq!(
            SessionHistory::effective_referrer("https://127.0.0.1/a", "http://127.0.0.1/b"),
            ""
        );
        assert_eq!(
            SessionHistory::effective_referrer("about:blank", "http://127.0.0.1/b"),
            ""
        );
    }
}
