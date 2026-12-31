//! CSSOM editing is independent of the style element's text. A text replacement
//! detaches the old sheet; retained rule wrappers still see their old contents.
use super::{
    NodeId, Tree, Viewport, cssom,
    media::{Device, MediaList},
};
use crate::{primitives::exception::DomException, protocol::service::ResultValue as Value};
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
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
    media: Rc<RefCell<MediaList>>,
}
pub(super) enum RuleKind {
    Style(cssom::StyleRule),
    Media {
        media: Rc<RefCell<MediaList>>,
        rules: Vec<Rule>,
    },
}
pub(super) struct RuleNode {
    pub(super) kind: RuleKind,
    pub(super) parent_rule: Option<Weak<RefCell<RuleNode>>>,
}
#[derive(Clone)]
pub struct Rule(pub(super) Rc<RefCell<RuleNode>>);
impl Rule {
    pub(super) fn from_parsed(parsed: cssom::Rule, parent: Option<&Rc<RefCell<RuleNode>>>) -> Self {
        let parent_rule = parent.map(Rc::downgrade);
        match parsed {
            cssom::Rule::Style(s) => Self(Rc::new(RefCell::new(RuleNode {
                kind: RuleKind::Style(s),
                parent_rule,
            }))),
            cssom::Rule::Media(m) => {
                let node = Rc::new(RefCell::new(RuleNode {
                    kind: RuleKind::Media {
                        media: Rc::new(RefCell::new(m.media)),
                        rules: Vec::new(),
                    },
                    parent_rule,
                }));
                let children: Vec<Rule> = m
                    .rules
                    .into_iter()
                    .map(|child| Self::from_parsed(child, Some(&node)))
                    .collect();
                if let RuleKind::Media { rules, .. } = &mut node.borrow_mut().kind {
                    *rules = children;
                }
                Self(node)
            }
        }
    }
    pub fn id(&self) -> usize {
        Rc::as_ptr(&self.0) as usize
    }
    pub fn is_media(&self) -> bool {
        matches!(self.0.borrow().kind, RuleKind::Media { .. })
    }
    pub fn rule_type(&self) -> u16 {
        if self.is_media() { 4 } else { 1 }
    }
    pub fn parent_rule(&self) -> Option<Rule> {
        self.0
            .borrow()
            .parent_rule
            .as_ref()
            .and_then(Weak::upgrade)
            .map(Rule)
    }
    pub(super) fn media_list(&self) -> Option<Rc<RefCell<MediaList>>> {
        match &self.0.borrow().kind {
            RuleKind::Media { media, .. } => Some(media.clone()),
            _ => None,
        }
    }
    pub(super) fn media_text(&self) -> String {
        match &self.0.borrow().kind {
            RuleKind::Media { media, .. } => media.borrow().media_text(),
            _ => String::new(),
        }
    }
    pub(super) fn child_len(&self) -> usize {
        match &self.0.borrow().kind {
            RuleKind::Media { rules, .. } => rules.len(),
            _ => 0,
        }
    }
    pub(super) fn child_item(&self, i: usize) -> Option<Rule> {
        match &self.0.borrow().kind {
            RuleKind::Media { rules, .. } => rules.get(i).cloned(),
            _ => None,
        }
    }
    pub(super) fn contains_descendant(&self, target_id: usize) -> bool {
        if self.id() == target_id {
            return true;
        }
        match &self.0.borrow().kind {
            RuleKind::Media { rules, .. } => rules.iter().any(|r| r.contains_descendant(target_id)),
            _ => false,
        }
    }
    pub(super) fn collect_matching(&self, viewport: Viewport, device: Device, out: &mut Vec<Rule>) {
        let borrow = self.0.borrow();
        match &borrow.kind {
            RuleKind::Style(_) => out.push(self.clone()),
            RuleKind::Media { media, rules } => {
                if media.borrow().matches(viewport, device) {
                    for child in rules {
                        child.collect_matching(viewport, device, out);
                    }
                }
            }
        }
    }
    pub(super) fn edit_children(&self, index: usize, insert: Option<&str>) -> Value {
        let parsed_new = if let Some(text) = insert {
            let mut parsed = cssom::sheet(text);
            if parsed.len() != 1 {
                return Value::Throw(DomException::new(
                    "Invalid rule.".into(),
                    "SyntaxError".into(),
                ));
            }
            Some(Self::from_parsed(parsed.remove(0), Some(&self.0)))
        } else {
            None
        };
        let mut guard = self.0.borrow_mut();
        let RuleKind::Media { rules, .. } = &mut guard.kind else {
            return Value::Throw(DomException::new(
                "Rule cannot contain child rules.".into(),
                "HierarchyRequestError".into(),
            ));
        };
        if index > rules.len() || (index == rules.len() && insert.is_none()) {
            return Value::Throw(DomException::new(
                "The rule index is out of range.".into(),
                "IndexSizeError".into(),
            ));
        }
        if let Some(child) = parsed_new {
            rules.insert(index, child);
            Value::Number(index as f64)
        } else {
            let removed = rules.remove(index);
            removed.0.borrow_mut().parent_rule = None;
            Value::Undefined
        }
    }
    pub(super) fn read_style<R>(&self, f: impl FnOnce(&cssom::StyleRule) -> R) -> Option<R> {
        let borrow = self.0.borrow();
        match &borrow.kind {
            RuleKind::Style(s) => Some(f(s)),
            _ => None,
        }
    }
    pub(super) fn with_style_mut<R>(
        &self,
        f: impl FnOnce(&mut cssom::StyleRule) -> R,
    ) -> Option<R> {
        let mut borrow = self.0.borrow_mut();
        match &mut borrow.kind {
            RuleKind::Style(s) => Some(f(s)),
            _ => None,
        }
    }
    pub fn text(&self, rules: crate::dom::tree::DomRules) -> String {
        match &self.0.borrow().kind {
            RuleKind::Style(s) => s.serialize(rules),
            RuleKind::Media { media, rules: list } => {
                let cond = media.borrow().media_text();
                if list.is_empty() {
                    format!("@media {cond} {{\n}}")
                } else {
                    let body = list
                        .iter()
                        .map(|r| format!("  {}", r.text(rules)))
                        .collect::<Vec<_>>()
                        .join("\n");
                    format!("@media {cond} {{\n{body}\n}}")
                }
            }
        }
    }
    pub fn selector(&self) -> String {
        self.read_style(|s| s.source.clone()).unwrap_or_default()
    }
    pub(super) fn set(&self, declarations: cssom::Declaration) {
        self.with_style_mut(|s| s.declaration = declarations);
    }
    pub(super) fn set_selector(&self, source: &str) -> bool {
        let Some(selector) = super::super::selector::StyleSelector::parse(source) else {
            return false;
        };
        self.with_style_mut(|rule| {
            rule.source = source.trim().into();
            rule.selector = selector;
        })
        .is_some()
    }
}
impl Sheet {
    fn new(source: &str, href: Option<String>, origin_clean: bool) -> Self {
        let rules = cssom::sheet(source)
            .into_iter()
            .map(|r| Rule::from_parsed(r, None))
            .collect();
        Self(Rc::new(Contents {
            rules: RefCell::new(rules),
            disabled: Cell::new(false),
            href,
            origin_clean,
            constructed: false,
            owner_doc: None,
            media: Rc::new(RefCell::new(MediaList::parse(""))),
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
            media: Rc::new(RefCell::new(MediaList::parse(&media))),
        }))
    }
    pub fn is_constructed(&self) -> bool {
        self.0.constructed
    }
    pub fn owner_doc(&self) -> Option<NodeId> {
        self.0.owner_doc
    }
    pub fn media_list(&self) -> Rc<RefCell<MediaList>> {
        self.0.media.clone()
    }
    pub fn media_text(&self) -> String {
        self.0.media.borrow().media_text()
    }
    pub fn replace_rules(&self, source: &str) {
        let rules = cssom::sheet(source)
            .into_iter()
            .map(|r| Rule::from_parsed(r, None))
            .collect();
        *self.0.rules.borrow_mut() = rules;
    }
    pub(super) fn collect_matching_style_rules(
        &self,
        viewport: Viewport,
        device: Device,
        out: &mut Vec<Rule>,
    ) {
        if self.disabled() {
            return;
        }
        if self.is_constructed() && !self.0.media.borrow().matches(viewport, device) {
            return;
        }
        for rule in self.0.rules.borrow().iter() {
            rule.collect_matching(viewport, device, out);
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
        let target = rule.id();
        self.0
            .rules
            .borrow()
            .iter()
            .any(|r| r.contains_descendant(target))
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
            rules.insert(index, Rule::from_parsed(parsed.remove(0), None));
            Value::Number(index as f64)
        } else {
            let removed = rules.remove(index);
            removed.0.borrow_mut().parent_rule = None;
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
    pub fn install_stylesheet(
        &mut self,
        node: NodeId,
        url: String,
        source: String,
        origin_clean: bool,
    ) {
        if !self.connected(node) {
            return;
        }
        let doc = self.document(node);
        let state = &mut self.documents.get_mut(&doc).unwrap().style;
        state
            .sheets
            .insert(node, Sheet::new(&source, Some(url), origin_clean));
        state.invalidate();
    }
    pub fn clear_stylesheet(&mut self, node: NodeId) {
        if !self.contains_id(node) {
            return;
        }
        let doc = self.document(node);
        if let Some(state) = self.documents.get_mut(&doc)
            && state.style.sheets.remove(&node).is_some()
        {
            state.style.invalidate();
        }
    }
    pub(super) fn collect_style_rules(
        &self,
        node: NodeId,
        viewport: Viewport,
        out: &mut Vec<Rule>,
    ) {
        let sheets = &self.documents[&self[node].document].style.sheets;
        if let Some(s) = sheets.get(&node) {
            s.collect_matching_style_rules(viewport, self.media, out);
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
