//! CSSOM editing is independent of the style element's text. A text replacement
//! detaches the old sheet; retained rule wrappers still see their old contents.
use super::{NodeId, Tree, cssom};
use crate::{primitives::exception::DomException, protocol::service::ResultValue as Value};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

#[derive(Clone)]
pub struct Sheet(Rc<Contents>);
struct Contents {
    rules: RefCell<Vec<Rule>>,
    disabled: Cell<bool>,
    href: Option<String>,
    origin_clean: bool,
    constructed: bool,
    owner_doc: Option<NodeId>,
    media_text: RefCell<String>,
}
#[derive(Clone)]
pub struct Rule(Rc<RefCell<cssom::Rule>>);
impl Rule {
    pub fn id(&self) -> usize {
        Rc::as_ptr(&self.0) as usize
    }
    pub(super) fn read(&self) -> std::cell::Ref<'_, cssom::Rule> {
        self.0.borrow()
    }
    pub fn text(&self, rules: crate::dom::tree::DomRules) -> String {
        self.0.borrow().serialize(rules)
    }
    pub fn selector(&self) -> String {
        self.0.borrow().source.clone()
    }
    pub(super) fn set(&self, declarations: cssom::Declaration) {
        self.0.borrow_mut().declaration = declarations;
    }
    pub(super) fn set_selector(&self, source: &str) -> bool {
        let Some(selector) = super::super::selector::StyleSelector::parse(source) else {
            return false;
        };
        let mut rule = self.0.borrow_mut();
        rule.source = source.trim().into();
        rule.selector = selector;
        true
    }
}
impl Sheet {
    fn new(source: &str, href: Option<String>, origin_clean: bool) -> Self {
        let rules = cssom::sheet(source)
            .into_iter()
            .map(|text| Rule(Rc::new(RefCell::new(text))))
            .collect();
        Self(Rc::new(Contents {
            rules: RefCell::new(rules),
            disabled: Cell::new(false),
            href,
            origin_clean,
            constructed: false,
            owner_doc: None,
            media_text: RefCell::new(String::new()),
        }))
    }
    pub fn constructed(owner_doc: NodeId, disabled: bool, media: String) -> Self {
        Self(Rc::new(Contents {
            rules: RefCell::new(Vec::new()),
            disabled: Cell::new(disabled),
            href: None,
            origin_clean: true,
            constructed: true,
            owner_doc: Some(owner_doc),
            media_text: RefCell::new(media),
        }))
    }
    pub fn is_constructed(&self) -> bool {
        self.0.constructed
    }
    pub fn owner_doc(&self) -> Option<NodeId> {
        self.0.owner_doc
    }
    pub fn media_text(&self) -> String {
        self.0.media_text.borrow().clone()
    }
    pub fn replace_rules(&self, source: &str) {
        let rules = cssom::sheet(source)
            .into_iter()
            .map(|text| Rule(Rc::new(RefCell::new(text))))
            .collect();
        *self.0.rules.borrow_mut() = rules;
    }
    pub(super) fn rules_snapshot(&self) -> Vec<Rule> {
        if self.disabled() {
            vec![]
        } else {
            self.0.rules.borrow().clone()
        }
    }
    pub fn id(&self) -> usize {
        Rc::as_ptr(&self.0) as usize
    }
    pub fn disabled(&self) -> bool {
        self.0.disabled.get()
    }
    pub fn disable(&self, value: bool) {
        self.0.disabled.set(value);
    }
    pub fn contains(&self, rule: &Rule) -> bool {
        self.0.rules.borrow().iter().any(|r| r.id() == rule.id())
    }
    pub fn len(&self) -> usize {
        self.0.rules.borrow().len()
    }
    pub fn is_empty(&self) -> bool {
        self.0.rules.borrow().is_empty()
    }
    pub fn item(&self, i: usize) -> Option<Rule> {
        self.0.rules.borrow().get(i).cloned()
    }
    pub fn edit(&self, index: usize, insert: Option<&str>) -> Value {
        let mut rules = self.0.rules.borrow_mut();
        if index > rules.len() || index == rules.len() && insert.is_none() {
            return Value::Throw(DomException::new(
                "The rule index is out of range.".into(),
                "IndexSizeError".into(),
            ));
        }
        if let Some(text) = insert {
            let mut parsed = cssom::sheet(text);
            if parsed.len() != 1 {
                return Value::Throw(DomException::new(
                    "Invalid rule.".into(),
                    "SyntaxError".into(),
                ));
            }
            rules.insert(index, Rule(Rc::new(RefCell::new(parsed.remove(0)))));
            Value::Number(index as f64)
        } else {
            rules.remove(index);
            Value::Undefined
        }
    }
    pub fn href(&self) -> Option<String> {
        self.0.href.clone()
    }
    pub fn origin_clean(&self) -> bool {
        self.0.origin_clean
    }
}
impl Tree {
    pub fn install_stylesheet(&mut self, node: NodeId, url: String, source: String) {
        if !self.connected(node) {
            return;
        }
        let doc = self.document(node);
        let origin_clean = url::Url::parse(&url)
            .ok()
            .zip(url::Url::parse(&self.documents[&doc].url).ok())
            .is_some_and(|(sheet, document)| sheet.origin() == document.origin());
        let state = &mut self.documents.get_mut(&doc).unwrap().style;
        state
            .sheets
            .insert(node, Sheet::new(&source, Some(url), origin_clean));
        state.current = None;
    }
    pub fn clear_stylesheet(&mut self, node: NodeId) {
        if !self.contains_id(node) {
            return;
        }
        let doc = self.document(node);
        if let Some(state) = self.documents.get_mut(&doc)
            && state.style.sheets.remove(&node).is_some()
        {
            state.style.current = None;
        }
    }
    pub(super) fn style_rules(&self, node: NodeId) -> Vec<Rule> {
        let sheets = &self.documents[&self[node].document].style.sheets;
        match sheets.get(&node) {
            Some(s) if !s.disabled() => s.0.rules.borrow().clone(),
            _ => vec![],
        }
    }
    pub(in crate::dom::tree) fn detach_sheets(&mut self, parent: NodeId, removed: &[NodeId]) {
        let doc = self[parent].document;
        if removed.is_empty() || self.documents[&doc].style.sheets.is_empty() {
            return;
        }
        let stale: Vec<_> = removed
            .iter()
            .flat_map(|&node| self.subtree(node))
            .filter(|&node| self.documents[&doc].style.sheets.contains_key(&node))
            .collect();
        let sheets = &mut self.documents.get_mut(&doc).unwrap().style.sheets;
        for node in stale {
            sheets.remove(&node);
        }
    }
    pub fn adopted_sheets(&self, scope: NodeId) -> &[Sheet] {
        if !self.contains_id(scope) {
            return &[];
        }
        if self[scope].kind == 9 {
            return self
                .documents
                .get(&scope)
                .map_or(&[], |d| d.adopted_sheets.as_slice());
        }
        if self.is_shadow_root(scope) {
            return self[scope]
                .shadow
                .as_deref()
                .map_or(&[], |m| m.adopted_sheets.as_slice());
        }
        &[]
    }
    pub fn set_adopted_sheets(&mut self, scope: NodeId, sheets: Vec<Sheet>) -> bool {
        if !self.contains_id(scope) {
            return false;
        }
        let doc = self.document(scope);
        if self[scope].kind == 9 {
            if let Some(d) = self.documents.get_mut(&scope) {
                d.adopted_sheets = sheets;
                self.clear_layout(doc);
                return true;
            }
            return false;
        }
        if self.is_shadow_root(scope)
            && let Some(meta) = self[scope].shadow.as_deref_mut()
        {
            meta.adopted_sheets = sheets;
            self.clear_layout(doc);
            return true;
        }
        false
    }
    pub(super) fn owns_sheet(&self, id: NodeId, sheet: &Sheet) -> bool {
        !sheet.is_constructed()
            && self.documents[&self[id].document]
                .style
                .sheets
                .get(&id)
                .is_some_and(|s| s.id() == sheet.id())
    }
    pub(super) fn style_nodes(&self, doc: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        self.subtree(doc).filter(|&node| self.is_style_node(node))
    }
    fn is_style_node(&self, id: NodeId) -> bool {
        if self[id].name == "link" {
            return self.documents[&self[id].document]
                .style
                .sheets
                .contains_key(&id);
        }
        self[id].name == "style"
            && self[id].kind == 1
            && self[id]
                .attr("type")
                .is_none_or(|t| t.is_empty() || t.eq_ignore_ascii_case("text/css"))
    }
    pub(super) fn sheet(&mut self, id: NodeId) -> Option<Sheet> {
        if !self.is_style_node(id) || !self.connected(id) {
            return None;
        }
        let doc = self[id].document;
        if let Some(sheet) = self.documents[&doc].style.sheets.get(&id) {
            return Some(sheet.clone());
        }
        let sheet = Sheet::new(&self.text_content(id), None, true);
        self.documents
            .get_mut(&doc)?
            .style
            .sheets
            .insert(id, sheet.clone());
        Some(sheet)
    }
}
