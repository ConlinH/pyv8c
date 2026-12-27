//! Property getters and selectors share these rules. Reflected attributes,
//! dirty control values and effective disabledness are distinct states.
use super::{Collection, Filter, HTML, LiveNode, NodeId, Tree};
use crate::{
    Action,
    binary::Blob,
    exception::DomException,
    http::form_data::{FormEntry, FormValue},
    service::{Argument, Param, ResultValue},
};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
};

pub(super) fn signature(owner: &str, key: &str, action: Action) -> Option<&'static [Param]> {
    let readonly = matches!(
        (owner, key),
        (
            "HTMLInputElement"
                | "HTMLTextAreaElement"
                | "HTMLSelectElement"
                | "HTMLOptionElement"
                | "HTMLButtonElement"
                | "HTMLLabelElement"
                | "HTMLFieldSetElement",
            "form"
        ) | (
            "HTMLInputElement" | "HTMLTextAreaElement" | "HTMLSelectElement" | "HTMLButtonElement",
            "labels"
        ) | ("HTMLInputElement", "list")
            | ("HTMLFormElement", "elements" | "length")
            | ("HTMLTextAreaElement", "type" | "textLength")
            | ("HTMLSelectElement", "type" | "options" | "selectedOptions")
            | ("HTMLOptionElement", "index")
            | ("HTMLLabelElement", "control")
            | ("HTMLFieldSetElement", "type" | "elements")
            | (
                "HTMLInputElement"
                    | "HTMLTextAreaElement"
                    | "HTMLSelectElement"
                    | "HTMLButtonElement"
                    | "HTMLFieldSetElement",
                "willValidate" | "validationMessage",
            )
    );
    if readonly {
        return (action == Action::Get).then_some(&[]);
    }
    if action == Action::Method {
        return Some(match (owner, key) {
            ("HTMLSelectElement", "item") => &[Param::Index],
            ("HTMLSelectElement", "namedItem") => &[Param::String],
            ("HTMLSelectElement", "remove") => &[Param::OptionalLong],
            (
                "HTMLInputElement"
                | "HTMLTextAreaElement"
                | "HTMLSelectElement"
                | "HTMLButtonElement"
                | "HTMLFieldSetElement",
                "setCustomValidity",
            ) => &[Param::String],
            _ => return None,
        });
    }
    let input = match (owner, key) {
        ("HTMLInputElement", "checked" | "defaultChecked" | "indeterminate")
        | ("HTMLInputElement" | "HTMLTextAreaElement", "readOnly")
        | ("HTMLInputElement" | "HTMLSelectElement", "multiple")
        | ("HTMLInputElement" | "HTMLTextAreaElement" | "HTMLSelectElement", "required")
        | ("HTMLOptionElement", "selected" | "defaultSelected")
        | ("HTMLFormElement", "noValidate")
        | ("HTMLButtonElement", "formNoValidate")
        | (
            "HTMLInputElement"
            | "HTMLTextAreaElement"
            | "HTMLSelectElement"
            | "HTMLOptionElement"
            | "HTMLOptGroupElement"
            | "HTMLFieldSetElement"
            | "HTMLButtonElement",
            "disabled",
        ) => &[Param::Boolean],
        ("HTMLInputElement" | "HTMLTextAreaElement", "value") => &[Param::NullToEmpty],
        ("HTMLInputElement", "size")
        | ("HTMLTextAreaElement", "rows" | "cols")
        | ("HTMLSelectElement", "size" | "length") => &[Param::Index],
        ("HTMLInputElement" | "HTMLTextAreaElement", "maxLength" | "minLength")
        | ("HTMLSelectElement", "selectedIndex") => &[Param::Long],
        ("HTMLFormElement", "action") | ("HTMLButtonElement", "formAction") => &[Param::UsvString],
        (
            "HTMLInputElement",
            "type" | "placeholder" | "name" | "defaultValue" | "min" | "max" | "step" | "pattern"
            | "autocomplete" | "accept" | "alt" | "src",
        )
        | (
            "HTMLTextAreaElement",
            "placeholder" | "name" | "defaultValue" | "wrap" | "autocomplete",
        )
        | ("HTMLSelectElement", "value" | "name" | "autocomplete")
        | ("HTMLOptionElement", "value" | "text" | "label")
        | ("HTMLOptGroupElement", "label")
        | (
            "HTMLFormElement",
            "name" | "method" | "enctype" | "encoding" | "target" | "acceptCharset"
            | "autocomplete",
        )
        | (
            "HTMLButtonElement",
            "name" | "value" | "type" | "formEnctype" | "formMethod" | "formTarget",
        )
        | ("HTMLLabelElement", "htmlFor")
        | ("HTMLFieldSetElement", "name") => &[Param::String],
        _ => return None,
    };
    match action {
        Action::Get => Some(&[]),
        Action::Set => Some(input),
        _ => None,
    }
}

fn normalize_lines(text: &str) -> Cow<'_, str> {
    if text.contains('\r') {
        text.replace("\r\n", "\n").replace('\r', "\n").into()
    } else {
        text.into()
    }
}

fn reflects_value(kind: &str) -> bool {
    matches!(
        kind,
        "checkbox" | "radio" | "button" | "image" | "hidden" | "submit" | "reset"
    )
}

fn input_value<'a>(kind: &str, raw: &'a str) -> Cow<'a, str> {
    match kind {
        "file" => "".into(),
        "number"
            if raw.ends_with('.')
                || raw.starts_with('+')
                || !raw.parse::<f64>().is_ok_and(f64::is_finite) =>
        {
            "".into()
        }
        "color"
            if raw.len() == 7
                && raw.starts_with('#')
                && raw.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit) =>
        {
            raw.to_ascii_lowercase().into()
        }
        "color" => "#000000".into(),
        "range" if raw.is_empty() => "50".into(),
        "text" | "tel" | "password" | "search" | "url" | "email" => {
            let value = if matches!(kind, "url" | "email") {
                raw.trim_ascii()
            } else {
                raw
            };
            if value.contains(['\r', '\n']) {
                value.replace(['\r', '\n'], "").into()
            } else {
                value.into()
            }
        }
        _ => raw.into(),
    }
}

fn parse_ascii_digits_u32(raw: Option<&str>) -> Option<u32> {
    let trimmed = raw?.trim_ascii_start();
    let end = trimmed
        .bytes()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(trimmed.len());
    (end > 0).then(|| trimmed[..end].parse::<u32>().ok())?
}

fn parse_positive_int(raw: Option<&str>, default: u32) -> u32 {
    parse_ascii_digits_u32(raw)
        .filter(|&n| n > 0 && n <= i32::MAX as u32)
        .unwrap_or(default)
}

fn parse_non_negative_long(raw: Option<&str>) -> i32 {
    parse_ascii_digits_u32(raw)
        .filter(|&n| n <= i32::MAX as u32)
        .map_or(-1, |n| n as i32)
}

fn parse_non_negative_int(raw: Option<&str>, default: u32) -> u32 {
    parse_ascii_digits_u32(raw)
        .filter(|&n| n <= i32::MAX as u32)
        .unwrap_or(default)
}

fn attr_name_for(owner: &str, key: &str) -> &'static str {
    match (owner, key) {
        (_, "defaultChecked") => "checked",
        (_, "defaultSelected") => "selected",
        ("input", "defaultValue") => "value",
        (_, "readOnly") => "readonly",
        (_, "maxLength") => "maxlength",
        (_, "minLength") => "minlength",
        (_, "noValidate") => "novalidate",
        (_, "acceptCharset") => "accept-charset",
        (_, "formAction") => "formaction",
        (_, "formEnctype") => "formenctype",
        (_, "formMethod") => "formmethod",
        (_, "formTarget") => "formtarget",
        (_, "formNoValidate") => "formnovalidate",
        (_, "htmlFor") => "for",
        (_, "encoding") => "enctype",
        _ => "",
    }
}

fn form_method_enum(raw: &str) -> &'static str {
    if raw.eq_ignore_ascii_case("post") {
        "post"
    } else if raw.eq_ignore_ascii_case("dialog") {
        "dialog"
    } else {
        "get"
    }
}

fn form_enctype_enum(raw: &str) -> &'static str {
    if raw.eq_ignore_ascii_case("multipart/form-data") {
        "multipart/form-data"
    } else if raw.eq_ignore_ascii_case("text/plain") {
        "text/plain"
    } else {
        "application/x-www-form-urlencoded"
    }
}

impl Tree {
    pub fn is_html_tag(&self, id: NodeId, tag: &str) -> bool {
        let node = &self[id];
        node.kind == 1 && node.namespace == HTML && node.name == tag
    }

    fn is_listed_control(&self, id: NodeId) -> bool {
        let node = &self[id];
        if node.kind != 1 || node.namespace != HTML {
            return false;
        }
        matches!(
            node.name.as_str(),
            "button" | "fieldset" | "object" | "output" | "select" | "textarea"
        ) || (node.name == "input" && self.input_type(id) != "image")
    }

    fn is_labelable(&self, id: NodeId) -> bool {
        let node = &self[id];
        if node.kind != 1 || node.namespace != HTML {
            return false;
        }
        matches!(
            node.name.as_str(),
            "button" | "meter" | "output" | "progress" | "select" | "textarea"
        ) || (node.name == "input" && self.input_type(id) != "hidden")
    }

    fn is_form_associated(&self, id: NodeId) -> bool {
        let node = &self[id];
        node.kind == 1
            && node.namespace == HTML
            && matches!(
                node.name.as_str(),
                "button" | "fieldset" | "input" | "object" | "output" | "select" | "textarea"
            )
    }

    pub(super) fn form_controls(&self, form: NodeId) -> Vec<NodeId> {
        self.subtree(self.root(form))
            .filter(|&id| self.is_listed_control(id) && self.form_owner(id) == Some(form))
            .collect()
    }

    pub(super) fn fieldset_controls(&self, fs: NodeId) -> Vec<NodeId> {
        self.subtree(fs)
            .skip(1)
            .filter(|&id| self.is_listed_control(id))
            .collect()
    }

    pub fn form_controls_len(&self, form: NodeId) -> usize {
        self.form_controls(form).len()
    }

    pub fn form_control_at(&self, form: NodeId, index: u32) -> Option<NodeId> {
        self.form_controls(form).get(index as usize).copied()
    }

    pub fn form_control_names(&self, form: NodeId) -> Vec<String> {
        let mut seen = HashSet::new();
        let mut names = Vec::new();
        for id in self.form_controls(form) {
            let node = &self[id];
            for value in [node.attr("id"), node.attr("name")].into_iter().flatten() {
                if !value.is_empty() && seen.insert(value) {
                    names.push(value.to_owned());
                }
            }
        }
        names
    }

    pub fn form_named_item(&self, form: NodeId, name: &str) -> Option<ResultValue> {
        if name.is_empty() {
            return None;
        }
        let matches: Vec<_> = self
            .form_controls(form)
            .into_iter()
            .filter(|&id| {
                let node = &self[id];
                node.attr("id") == Some(name) || node.attr("name") == Some(name)
            })
            .collect();
        match matches.as_slice() {
            [] => None,
            [single] => Some(ResultValue::Node(*single)),
            _ => Some(ResultValue::Collection(Collection::new(
                form,
                Filter::FormNamed(name.to_owned()),
            ))),
        }
    }

    pub(super) fn select_options(&self, select: NodeId) -> Vec<NodeId> {
        self.options(select).collect()
    }

    pub fn select_options_len(&self, select: NodeId) -> usize {
        self.options(select).count()
    }

    pub fn select_option_at(&self, select: NodeId, index: u32) -> Option<NodeId> {
        self.options(select).nth(index as usize)
    }

    pub(super) fn select_named_item(&self, select: NodeId, name: &str) -> Option<NodeId> {
        if name.is_empty() {
            return None;
        }
        let mut by_name = None;
        for id in self.options(select) {
            let node = &self[id];
            if node.attr("id") == Some(name) {
                return Some(id);
            }
            if by_name.is_none() && node.attr("name") == Some(name) {
                by_name = Some(id);
            }
        }
        by_name
    }

    pub(super) fn select_selected_index(&self, select: NodeId) -> i32 {
        self.options(select)
            .position(|id| self.selected(id))
            .map_or(-1, |idx| idx as i32)
    }

    pub(super) fn set_select_selected_index(&mut self, select: NodeId, index: i32) {
        let options: Vec<_> = self.options(select).collect();
        let chosen = (index >= 0).then_some(index as usize);
        for (i, id) in options.into_iter().enumerate() {
            let hit = chosen == Some(i);
            let state = self[id].form.get_or_insert_default();
            state.selected = Some(hit);
            state.selected_dirty = true;
            self.invalidate_style(id);
        }
        self.bump_form_state();
    }

    pub(super) fn set_select_length(&mut self, select: NodeId, target: u32) {
        const MAX_OPTIONS: usize = 10_000;
        let target = (target as usize).min(MAX_OPTIONS);
        let options: Vec<_> = self.options(select).collect();
        if target < options.len() {
            for id in options[target..].iter().rev().copied() {
                if let Some(parent) = self[id].parent {
                    let pos = self[id].position;
                    self.splice_children(parent, pos, 1, &[]);
                }
            }
        } else if target > options.len() {
            let doc = self[select].document;
            let added: Vec<_> = (0..(target - options.len()))
                .map(|_| self.allocate(LiveNode::new(doc, 1, "option", "")))
                .collect();
            let at = self[select].children.len();
            self.splice_children(select, at, 0, &added);
        }
        self.normalize_select(select, None);
        self.bump_form_state();
    }

    pub(super) fn select_remove_index(&mut self, select: NodeId, index: i32) {
        if index < 0 {
            return;
        }
        let Some(id) = self.options(select).nth(index as usize) else {
            return;
        };
        if let Some(parent) = self[id].parent {
            let pos = self[id].position;
            self.splice_children(parent, pos, 1, &[]);
            self.bump_form_state();
        }
    }

    fn option_text(&self, id: NodeId) -> String {
        let mut out = String::new();
        let mut stack: Vec<NodeId> = self[id].children.iter().rev().copied().collect();
        while let Some(cur) = stack.pop() {
            let node = &self[cur];
            if node.kind == 1 && node.name == "script" {
                continue;
            }
            if node.kind == 3 {
                out.push_str(&node.text);
            } else {
                stack.extend(node.children.iter().rev().copied());
            }
        }
        out.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
    }

    pub(super) fn label_control(&self, id: NodeId) -> Option<NodeId> {
        if let Some(for_val) = self[id].attr("for") {
            if for_val.is_empty() {
                return None;
            }
            let target = self
                .subtree(self.root(id))
                .find(|&n| self[n].kind == 1 && self[n].attr("id") == Some(for_val))?;
            return self.is_labelable(target).then_some(target);
        }
        self.subtree(id).skip(1).find(|&n| self.is_labelable(n))
    }

    fn element_form(&self, id: NodeId) -> Option<NodeId> {
        match self[id].name.as_str() {
            "option" => self.select_owner(id).and_then(|s| self.form_owner(s)),
            "label" => self
                .label_control(id)
                .filter(|&c| self.is_form_associated(c))
                .and_then(|c| self.form_owner(c)),
            _ => self.form_owner(id),
        }
    }

    fn input_list(&self, id: NodeId) -> Option<NodeId> {
        if !matches!(
            self.input_type(id),
            "text"
                | "search"
                | "url"
                | "tel"
                | "email"
                | "date"
                | "month"
                | "week"
                | "time"
                | "datetime-local"
                | "number"
                | "range"
                | "color"
        ) {
            return None;
        }
        let target_id = self[id].attr("list").filter(|s| !s.is_empty())?;
        self.subtree(self.root(id))
            .find(|&n| self[n].attr("id") == Some(target_id) && self.is_html_tag(n, "datalist"))
    }

    fn button_type(&self, id: NodeId) -> &'static str {
        let Some(raw) = self[id].attr("type") else {
            return "submit";
        };
        if raw.eq_ignore_ascii_case("reset") {
            "reset"
        } else if raw.eq_ignore_ascii_case("button") {
            "button"
        } else {
            "submit"
        }
    }

    fn resolved_action_url(&self, id: NodeId, attr: &str) -> String {
        let raw = self[id].attr(attr).unwrap_or_default().trim_ascii();
        if raw.is_empty() {
            return self.documents[&self.document(id)].url.clone();
        }
        let base = self.base_uri(id);
        url::Url::parse(&base)
            .and_then(|u| u.join(raw))
            .map_or_else(|_| raw.to_owned(), String::from)
    }

    pub(super) fn radio_node_list_value(&self, members: &[NodeId]) -> String {
        members
            .iter()
            .copied()
            .find(|&id| {
                self.is_html_tag(id, "input") && self.input_type(id) == "radio" && self.checked(id)
            })
            .map(|id| self.value(id).into_owned())
            .unwrap_or_default()
    }

    pub(super) fn set_radio_node_list_value(&mut self, members: &[NodeId], value: &str) {
        let matched = members.iter().copied().find(|&id| {
            if !self.is_html_tag(id, "input") || self.input_type(id) != "radio" {
                return false;
            }
            match self[id].attr("value") {
                None => value == "on",
                Some(raw) => raw == value,
            }
        });
        if let Some(el) = matched {
            let state = self[el].form.get_or_insert_default();
            state.checked = Some(true);
            state.checked_dirty = true;
            self.check_radios(&[el], false);
            self.invalidate_style(el);
            self.bump_form_state();
        }
    }

    pub fn reset_form(&mut self, form: NodeId) {
        let controls: Vec<_> = self
            .subtree(self.root(form))
            .filter(|&id| {
                self[id].kind == 1
                    && self[id].namespace == HTML
                    && matches!(self[id].name.as_str(), "input" | "textarea" | "select")
                    && self.form_owner(id) == Some(form)
            })
            .collect();
        let mut radios = Vec::new();
        for id in controls {
            match self[id].name.as_str() {
                "input" => {
                    if let Some(state) = self[id].form.as_mut() {
                        state.value = None;
                        state.checked = None;
                        state.checked_dirty = false;
                    }
                    if self.input_type(id) == "radio" && self.checked(id) {
                        radios.push(id);
                    }
                }
                "textarea" => {
                    if let Some(state) = self[id].form.as_mut() {
                        state.value = None;
                    }
                }
                "select" => {
                    let options: Vec<_> = self.options(id).collect();
                    for opt in options {
                        if let Some(state) = self[opt].form.as_mut() {
                            state.selected = None;
                            state.selected_dirty = false;
                        }
                        self.invalidate_style(opt);
                    }
                    self.normalize_select(id, None);
                }
                _ => {}
            }
            self.invalidate_style(id);
        }
        self.check_radios(&radios, false);
        self.bump_form_state();
    }

    pub fn input_type(&self, id: NodeId) -> &'static str {
        let Some(raw) = self[id].attr("type") else {
            return "text";
        };
        [
            "text",
            "checkbox",
            "radio",
            "button",
            "color",
            "date",
            "datetime-local",
            "email",
            "file",
            "hidden",
            "image",
            "month",
            "number",
            "password",
            "range",
            "reset",
            "search",
            "submit",
            "tel",
            "time",
            "url",
            "week",
        ]
        .into_iter()
        .find(|s| raw.eq_ignore_ascii_case(s))
        .unwrap_or("text")
    }

    pub(super) fn checked(&self, id: NodeId) -> bool {
        self[id]
            .form
            .as_ref()
            .and_then(|f| f.checked)
            .unwrap_or_else(|| self[id].attr("checked").is_some())
    }

    pub(super) fn selected(&self, id: NodeId) -> bool {
        self[id]
            .form
            .as_ref()
            .and_then(|f| f.selected)
            .unwrap_or_else(|| self[id].attr("selected").is_some())
    }

    pub(super) fn indeterminate(&self, id: NodeId) -> bool {
        self[id].form.as_ref().is_some_and(|f| f.indeterminate)
    }

    pub(super) fn disabled(&self, id: NodeId) -> bool {
        let node = &self[id];
        if node.attr("disabled").is_some() {
            return true;
        }
        let option = matches!(node.name.as_str(), "option" | "optgroup");
        let mut child = id;
        while let Some(parent) = self[child].parent {
            let ancestor = &self[parent];
            if ancestor.namespace == HTML && ancestor.attr("disabled").is_some() {
                match ancestor.name.as_str() {
                    "optgroup" if option => return true,
                    "select" if option && !self.rules.independent_option_disabledness => {
                        return true;
                    }
                    // The first legend exempts only this fieldset, not an outer one.
                    "fieldset"
                        if (!option || !self.rules.independent_option_disabledness)
                            && (self[child].name != "legend"
                                || ancestor.children.iter().copied().find(|&n| {
                                    self[n].namespace == HTML && self[n].name == "legend"
                                }) != Some(child)) =>
                    {
                        return true;
                    }
                    _ => (),
                }
            }
            child = parent;
        }
        false
    }

    pub(super) fn form_owner(&self, id: NodeId) -> Option<NodeId> {
        if let Some(name) = self[id].attr("form") {
            let root = self.root(id);
            if self[root].kind != 9 || name.is_empty() {
                return None;
            }
            return self
                .subtree(root)
                .find(|&n| self[n].attr("id") == Some(name))
                .filter(|&n| self[n].namespace == HTML && self[n].name == "form");
        }
        std::iter::successors(self[id].parent, |&n| self[n].parent)
            .find(|&n| self[n].namespace == HTML && self[n].name == "form")
    }

    fn radio_key(&self, id: NodeId) -> Option<(Option<NodeId>, &str)> {
        let name = self[id].attr("name").filter(|n| !n.is_empty())?;
        (self[id].namespace == HTML && self[id].name == "input" && self.input_type(id) == "radio")
            .then(|| (self.form_owner(id), name))
    }

    pub(super) fn radio_group_checked(&self, id: NodeId) -> bool {
        self.checked(id)
            || self.radio_key(id).is_some_and(|key| {
                self.subtree(self.root(id))
                    .any(|n| self.checked(n) && self.radio_key(n) == Some(key))
            })
    }

    fn check_radios(&mut self, radios: &[NodeId], inserted: bool) {
        let Some(&first) = radios.first() else { return };
        let root = self.root(first);
        let mut winners = HashMap::new();
        for &radio in radios {
            if let Some(key) = self.radio_key(radio)
                && (!inserted || self[root].kind == 9 || key.0.is_some())
            {
                winners.insert(key, radio);
            }
        }
        if winners.is_empty() {
            return;
        }
        let others: Vec<_> = self
            .subtree(root)
            .filter(|&id| {
                self.checked(id)
                    && self
                        .radio_key(id)
                        .and_then(|key| winners.get(&key))
                        .is_some_and(|&winner| winner != id)
            })
            .collect();
        for other in others {
            let state = self[other].form.get_or_insert_default();
            state.checked = Some(false);
            state.checked_dirty = true;
            self.invalidate_style(other);
        }
        self.bump_form_state();
    }

    fn select_owner(&self, id: NodeId) -> Option<NodeId> {
        let mut parent = self[id].parent?;
        if self[parent].name == "optgroup" {
            parent = self[parent].parent?;
        }
        (self[parent].name == "select" && self[parent].namespace == HTML).then_some(parent)
    }

    fn options(&self, select: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        self.subtree(select).skip(1).filter(move |&n| {
            self[n].name == "option"
                && self[n].namespace == HTML
                && self.select_owner(n) == Some(select)
        })
    }

    // A single-select prefers a newly selected option, then the last selected
    // item, then its first available option unless rendered as a list box.
    fn normalize_select(&mut self, select: NodeId, preferred: Option<NodeId>) {
        let node = &self[select];
        if node.attr("multiple").is_some() {
            return;
        }
        let list = node
            .attr("size")
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0)
            > 1;
        let chosen = preferred
            .or_else(|| self.options(select).filter(|&n| self.selected(n)).last())
            .or_else(|| {
                if list {
                    return None;
                }
                self.options(select).find(|&n| {
                    let option = &self[n];
                    option.attr("disabled").is_none()
                        && !option.parent.is_some_and(|p| {
                            self[p].name == "optgroup" && self[p].attr("disabled").is_some()
                        })
                })
            });
        let changed: Vec<_> = self
            .options(select)
            .filter(|&n| self.selected(n) != (Some(n) == chosen))
            .collect();
        let mutated = !changed.is_empty();
        for id in changed {
            self[id].form.get_or_insert_default().selected = Some(Some(id) == chosen);
            self.invalidate_style(id);
        }
        if mutated {
            self.bump_form_state();
        }
    }

    pub(super) fn form_inserted(&mut self, roots: &[NodeId]) {
        let mut selects = HashMap::new();
        let mut radios = Vec::new();
        // Most edits insert text or a leaf element. Avoid a traversal stack
        // for those, and normalize each affected group once per batch.
        for &root in roots {
            let node = &self[root];
            if node.children.is_empty() && !matches!(node.name.as_str(), "option" | "input") {
                continue;
            }
            for id in self.subtree(root) {
                if self[id].namespace != HTML {
                    continue;
                }
                match self[id].name.as_str() {
                    "option" => {
                        if let Some(select) = self.select_owner(id) {
                            let preferred = selects.entry(select).or_default();
                            if self.selected(id) {
                                *preferred = Some(id);
                            }
                        }
                    }
                    "input" if self.checked(id) && self.input_type(id) == "radio" => {
                        radios.push(id)
                    }
                    _ => (),
                }
            }
        }
        for (select, preferred) in selects {
            self.normalize_select(select, preferred);
        }
        self.check_radios(&radios, true);
    }

    pub(super) fn form_removed(&mut self, parent: NodeId) {
        match self[parent].name.as_str() {
            "select" => self.normalize_select(parent, None),
            "optgroup" => {
                if let Some(select) = self.select_owner(parent) {
                    self.normalize_select(select, None);
                }
            }
            _ => (),
        }
    }

    pub(super) fn form_attr_changed(&mut self, id: NodeId, name: &str) {
        let node = &self[id];
        if node.namespace != HTML {
            return;
        }
        match (node.name.as_str(), name) {
            ("input", "checked" | "type" | "name" | "form") => {
                if name == "checked" && !node.form.as_ref().is_some_and(|f| f.checked_dirty) {
                    self[id].form.get_or_insert_default().checked = None;
                }
                let kind = self.input_type(id);
                if name == "type" {
                    let state = self[id].form.get_or_insert_default();
                    state.file_list_gen = state.file_list_gen.wrapping_add(1);
                }
                if name == "type"
                    && (reflects_value(kind) || kind == "file")
                    && let Some(value) = self[id].form.as_mut().and_then(|f| f.value.take())
                    && !value.is_empty()
                    && kind != "file"
                {
                    self.set_attr(id, "value", Some(&value));
                }
                if kind == "radio" && self.checked(id) {
                    self.check_radios(&[id], false);
                }
            }
            ("option", "selected") if !node.form.as_ref().is_some_and(|f| f.selected_dirty) => {
                self[id].form.get_or_insert_default().selected = None;
                if let Some(select) = self.select_owner(id) {
                    self.normalize_select(select, self.selected(id).then_some(id));
                }
            }
            ("select", "multiple" | "size") => self.normalize_select(id, None),
            _ => (),
        }
    }

    pub(super) fn value(&self, id: NodeId) -> Cow<'_, str> {
        let node = &self[id];
        let dirty = node.form.as_ref().and_then(|state| state.value.as_deref());
        match node.name.as_str() {
            "textarea" => {
                if let Some(text) = dirty {
                    text.into()
                } else {
                    let text = self.text_content(id);
                    normalize_lines(&text).into_owned().into()
                }
            }
            "option" => {
                if let Some(value) = node.attr("value") {
                    value.into()
                } else {
                    self.option_text(id).into()
                }
            }
            "button" => node.attr("value").unwrap_or_default().into(),
            "select" => self
                .options(id)
                .find(|&n| self.selected(n))
                .map_or_else(Cow::default, |n| self.value(n)),
            _ => {
                let kind = self.input_type(id);
                let fallback = if matches!(kind, "checkbox" | "radio") {
                    "on"
                } else {
                    ""
                };
                input_value(
                    kind,
                    dirty.or_else(|| node.attr("value")).unwrap_or(fallback),
                )
            }
        }
    }

    fn set_value(&mut self, id: NodeId, value: &str) -> ResultValue {
        match self[id].name.as_str() {
            "select" => {
                let options: Vec<_> = self.options(id).collect();
                let chosen = options.iter().copied().find(|&n| self.value(n) == value);
                for n in options {
                    let state = self[n].form.get_or_insert_default();
                    state.selected = Some(Some(n) == chosen);
                    state.selected_dirty |= Some(n) == chosen;
                    self.invalidate_style(n);
                }
                self.bump_form_state();
            }
            "textarea" => {
                self[id].form.get_or_insert_default().value =
                    Some(normalize_lines(value).into_owned())
            }
            "input" => {
                let kind = self.input_type(id);
                if kind == "file" && !value.is_empty() {
                    return ResultValue::Throw(DomException::new(
                        "Failed to set the 'value' property on 'HTMLInputElement': This input element accepts a filename, which may only be programmatically set to the empty string.".into(),
                        "InvalidStateError".into()));
                }
                if reflects_value(kind) {
                    self.set_attr(id, "value", Some(value));
                } else {
                    self[id].form.get_or_insert_default().value =
                        Some(input_value(kind, value).into_owned());
                }
            }
            _ => self.set_attr(id, "value", Some(value)),
        }
        ResultValue::Undefined
    }

    pub(super) fn form(
        &mut self,
        id: NodeId,
        key: &str,
        write: bool,
        args: &[Argument],
    ) -> Option<ResultValue> {
        use ResultValue::{Bool, Collection as Coll, Node, Null, Number, Text, Throw, Undefined};
        let owner = self[id].name.clone();
        let mapped = attr_name_for(&owner, key);
        let attr = if mapped.is_empty() { key } else { mapped };
        if !write {
            return Some(match (owner.as_str(), key) {
                (_, "form") => self.element_form(id).map_or(Null, Node),
                (_, "labels") => {
                    if owner == "input" && self.input_type(id) == "hidden" {
                        Null
                    } else {
                        Coll(Collection::new(id, Filter::Labels))
                    }
                }
                ("input", "list") => self.input_list(id).map_or(Null, Node),
                ("form", "elements") => Coll(Collection::new(id, Filter::FormElements)),
                ("form", "length") => Number(self.form_controls_len(id) as f64),
                ("form", "method") => {
                    Text(form_method_enum(self[id].attr("method").unwrap_or_default()).into())
                }
                ("form", "enctype" | "encoding") => {
                    Text(form_enctype_enum(self[id].attr("enctype").unwrap_or_default()).into())
                }
                ("form", "autocomplete") => {
                    let is_off = self[id]
                        .attr("autocomplete")
                        .is_some_and(|v| v.eq_ignore_ascii_case("off"));
                    Text(if is_off { "off" } else { "on" }.into())
                }
                ("form", "action") => Text(self.resolved_action_url(id, "action")),
                ("button", "type") => Text(self.button_type(id).into()),
                ("button", "formMethod") => Text(
                    self[id]
                        .attr("formmethod")
                        .map_or("", form_method_enum)
                        .into(),
                ),
                ("button", "formEnctype") => Text(
                    self[id]
                        .attr("formenctype")
                        .map_or("", form_enctype_enum)
                        .into(),
                ),
                ("button", "formAction") => Text(self.resolved_action_url(id, "formaction")),
                ("input", "src") => {
                    let raw = self[id].attr("src").unwrap_or_default().trim_ascii();
                    if raw.is_empty() {
                        Text(String::new())
                    } else {
                        let base = self.base_uri(id);
                        Text(
                            url::Url::parse(&base)
                                .and_then(|u| u.join(raw))
                                .map_or_else(|_| raw.to_owned(), String::from),
                        )
                    }
                }
                ("input", "size") => Number(parse_positive_int(self[id].attr("size"), 20).into()),
                ("input" | "textarea", "maxLength" | "minLength") => {
                    Number(parse_non_negative_long(self[id].attr(attr)).into())
                }
                ("textarea", "rows") => Number(parse_positive_int(self[id].attr("rows"), 2).into()),
                ("textarea", "cols") => {
                    Number(parse_positive_int(self[id].attr("cols"), 20).into())
                }
                ("textarea", "defaultValue") => Text(self.text_content(id)),
                ("textarea", "textLength") => Number(self.value(id).encode_utf16().count() as f64),
                ("textarea", "type") => Text("textarea".into()),
                ("select", "type") => Text(
                    if self[id].attr("multiple").is_some() {
                        "select-multiple"
                    } else {
                        "select-one"
                    }
                    .into(),
                ),
                ("select", "size") => {
                    Number(parse_non_negative_int(self[id].attr("size"), 0).into())
                }
                ("select", "length") => Number(self.select_options_len(id) as f64),
                ("select", "selectedIndex") => Number(self.select_selected_index(id).into()),
                ("select", "options") => Coll(Collection::new(id, Filter::SelectOptions)),
                ("select", "selectedOptions") => Coll(Collection::new(id, Filter::SelectedOptions)),
                ("select", "item") => {
                    let Argument::Index(index) = *args.first()? else {
                        return None;
                    };
                    self.select_option_at(id, index).map_or(Null, Node)
                }
                ("select", "namedItem") => {
                    let name = args.first()?.text()?;
                    self.select_named_item(id, name).map_or(Null, Node)
                }
                ("option", "index") => {
                    let idx = self
                        .select_owner(id)
                        .and_then(|s| self.options(s).position(|n| n == id))
                        .unwrap_or(0);
                    Number(idx as f64)
                }
                ("option", "text") => Text(self.option_text(id)),
                ("option", "label") => Text(
                    self[id]
                        .attr("label")
                        .map_or_else(|| self.option_text(id), str::to_owned),
                ),
                ("label", "control") => self.label_control(id).map_or(Null, Node),
                ("fieldset", "type") => Text("fieldset".into()),
                ("fieldset", "elements") => Coll(Collection::new(id, Filter::FieldSetElements)),
                (_, "willValidate") => Bool(self.will_validate(id)),
                (_, "validationMessage") => Text(self.validation_message(id)),
                (_, "setCustomValidity") => {
                    self.set_custom_validity(id, args.first()?.text().unwrap_or_default());
                    Undefined
                }
                (_, "checked") => Bool(self.checked(id)),
                (_, "indeterminate") => Bool(self.indeterminate(id)),
                (_, "selected") => Bool(self.selected(id)),
                (_, "value") => Text(self.value(id).into_owned()),
                (_, "type") => Text(self.input_type(id).into()),
                (
                    _,
                    "name" | "placeholder" | "defaultValue" | "min" | "max" | "step" | "pattern"
                    | "autocomplete" | "accept" | "alt" | "target" | "acceptCharset" | "wrap"
                    | "label" | "formTarget" | "htmlFor",
                ) => Text(self[id].attr(attr).unwrap_or_default().into()),
                _ => Bool(self[id].attr(attr).is_some()),
            });
        }
        let arg = args.first()?;
        if key == "value" {
            return Some(self.set_value(id, arg.text().unwrap_or_default()));
        }
        match (owner.as_str(), key, arg) {
            ("input", "size", Argument::Index(val)) => {
                if *val == 0 {
                    return Some(Throw(DomException::new(
                        "Failed to set the 'size' property on 'HTMLInputElement': The value provided is 0, which is an invalid value.".into(),
                        "IndexSizeError".into(),
                    )));
                }
                self.set_attr(id, "size", Some(&val.to_string()));
            }
            ("textarea", "rows" | "cols", Argument::Index(val)) => {
                let default = if key == "rows" { 2 } else { 20 };
                let stored = if *val == 0 { default } else { *val };
                self.set_attr(id, key, Some(&stored.to_string()));
            }
            ("input" | "textarea", "maxLength" | "minLength", Argument::Index(val)) => {
                let signed = *val as i32;
                if signed < 0 {
                    return Some(Throw(DomException::new(
                        format!(
                            "Failed to set the '{key}' property: The value provided ({signed}) is negative."
                        ),
                        "IndexSizeError".into(),
                    )));
                }
                self.set_attr(id, attr, Some(&signed.to_string()));
            }
            ("textarea", "defaultValue", Argument::Text(text))
            | ("option", "text", Argument::Text(text)) => {
                self.replace_text(id, text);
            }
            ("select", "size", Argument::Index(val)) => {
                self.set_attr(id, "size", Some(&val.to_string()));
            }
            ("select", "length", Argument::Index(val)) => {
                self.set_select_length(id, *val);
            }
            ("select", "selectedIndex", Argument::Index(val)) => {
                self.set_select_selected_index(id, *val as i32);
            }
            (_, "checked", Argument::Bool(value)) => {
                let state = self[id].form.get_or_insert_default();
                state.checked = Some(*value);
                state.checked_dirty = true;
                if *value && self.input_type(id) == "radio" {
                    self.check_radios(&[id], false);
                }
                self.invalidate_style(id);
                self.bump_form_state();
            }
            (_, "selected", Argument::Bool(value)) => {
                let state = self[id].form.get_or_insert_default();
                state.selected = Some(*value);
                state.selected_dirty = true;
                if let Some(select) = self.select_owner(id) {
                    self.normalize_select(select, value.then_some(id));
                }
                self.invalidate_style(id);
                self.bump_form_state();
            }
            (_, "indeterminate", Argument::Bool(value)) => {
                self[id].form.get_or_insert_default().indeterminate = *value;
                self.invalidate_style(id);
                self.bump_form_state();
            }
            (_, _, Argument::Bool(value)) => self.set_attr(id, attr, value.then_some("")),
            (_, _, Argument::Text(value)) => self.set_attr(id, attr, Some(value)),
            _ => return None,
        }
        Some(Undefined)
    }

    pub fn form_data_entries(
        &self,
        form: NodeId,
        submitter: Option<NodeId>,
    ) -> Result<Vec<FormEntry>, FormSubmitError> {
        if let Some(sub) = submitter {
            let node = &self[sub];
            let is_submit_button = node.kind == 1
                && node.namespace == HTML
                && ((node.name == "input" && matches!(self.input_type(sub), "submit" | "image"))
                    || (node.name == "button" && self.button_type(sub) == "submit"));
            if !is_submit_button {
                return Err(FormSubmitError::InvalidSubmitter);
            }
            if self.form_owner(sub) != Some(form) {
                return Err(FormSubmitError::NotOwned);
            }
        }
        let mut entries = Vec::new();
        for field in self.subtree(self.root(form)) {
            let node = &self[field];
            if node.kind != 1 || node.namespace != HTML {
                continue;
            }
            if self.form_owner(field) != Some(form) || self.disabled(field) {
                continue;
            }
            let is_submittable = matches!(
                node.name.as_str(),
                "button" | "input" | "select" | "textarea"
            );
            if !is_submittable {
                continue;
            }
            let is_button = node.name == "button"
                || (node.name == "input"
                    && matches!(
                        self.input_type(field),
                        "submit" | "reset" | "button" | "image"
                    ));
            if is_button && submitter != Some(field) {
                continue;
            }
            if node.name == "input"
                && matches!(self.input_type(field), "checkbox" | "radio")
                && !self.checked(field)
            {
                continue;
            }
            if node.name == "input" && self.input_type(field) == "image" {
                let prefix = node.attr("name").unwrap_or_default();
                let (x_name, y_name) = if prefix.is_empty() {
                    ("x".to_owned(), "y".to_owned())
                } else {
                    (format!("{prefix}.x"), format!("{prefix}.y"))
                };
                entries.push(FormEntry {
                    name: x_name,
                    value: FormValue::Text("0".into()),
                });
                entries.push(FormEntry {
                    name: y_name,
                    value: FormValue::Text("0".into()),
                });
                continue;
            }
            let Some(name) = node.attr("name").filter(|n| !n.is_empty()) else {
                continue;
            };
            match node.name.as_str() {
                "select" => {
                    for opt in self.options(field) {
                        if self.selected(opt) && !self.disabled(opt) {
                            entries.push(FormEntry {
                                name: name.to_owned(),
                                value: FormValue::Text(self.value(opt).into_owned()),
                            });
                        }
                    }
                }
                "input" if self.input_type(field) == "file" => {
                    entries.push(FormEntry {
                        name: name.to_owned(),
                        value: FormValue::File {
                            blob: Blob::from_bytes(Vec::new(), "application/octet-stream")
                                .as_file("", None),
                            handle: None,
                        },
                    });
                }
                "input"
                    if self.input_type(field) == "hidden"
                        && name.eq_ignore_ascii_case("_charset_")
                        && node.attr("value").is_none() =>
                {
                    entries.push(FormEntry {
                        name: name.to_owned(),
                        value: FormValue::Text("UTF-8".into()),
                    });
                }
                _ => {
                    entries.push(FormEntry {
                        name: name.to_owned(),
                        value: FormValue::Text(self.value(field).into_owned()),
                    });
                }
            }
        }
        Ok(entries)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum FormSubmitError {
    InvalidSubmitter,
    NotOwned,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Validity {
    pub bad_input: bool,
    pub custom_error: bool,
    pub pattern_mismatch: bool,
    pub range_overflow: bool,
    pub range_underflow: bool,
    pub step_mismatch: bool,
    pub too_long: bool,
    pub too_short: bool,
    pub type_mismatch: bool,
    pub value_missing: bool,
}

impl Validity {
    pub fn valid(&self) -> bool {
        !(self.bad_input
            || self.custom_error
            || self.pattern_mismatch
            || self.range_overflow
            || self.range_underflow
            || self.step_mismatch
            || self.too_long
            || self.too_short
            || self.type_mismatch
            || self.value_missing)
    }
    pub fn flag(&self, key: &str) -> Option<bool> {
        Some(match key {
            "badInput" => self.bad_input,
            "customError" => self.custom_error,
            "patternMismatch" => self.pattern_mismatch,
            "rangeOverflow" => self.range_overflow,
            "rangeUnderflow" => self.range_underflow,
            "stepMismatch" => self.step_mismatch,
            "tooLong" => self.too_long,
            "tooShort" => self.too_short,
            "typeMismatch" => self.type_mismatch,
            "valueMissing" => self.value_missing,
            "valid" => self.valid(),
            _ => return None,
        })
    }
}

fn is_valid_email(value: &str) -> bool {
    let Some((local, domain)) = value.split_once('@') else {
        return false;
    };
    if local.is_empty() || domain.is_empty() || domain.contains('@') {
        return false;
    }
    let local_ok = local.bytes().all(|b| {
        b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'.' | b'!'
                    | b'#'
                    | b'$'
                    | b'%'
                    | b'&'
                    | b'\''
                    | b'*'
                    | b'+'
                    | b'-'
                    | b'/'
                    | b'='
                    | b'?'
                    | b'^'
                    | b'_'
                    | b'`'
                    | b'{'
                    | b'|'
                    | b'}'
                    | b'~'
            )
    });
    if !local_ok {
        return false;
    }
    domain.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

fn parse_number_attr(raw: Option<&str>) -> Option<f64> {
    let s = raw?.trim();
    if s.is_empty() {
        return None;
    }
    s.parse::<f64>().ok().filter(|n| n.is_finite())
}

impl Tree {
    pub fn button_is_submit(&self, id: NodeId) -> bool {
        let node = &self[id];
        if node.kind != 1 || node.namespace != HTML {
            return false;
        }
        (node.name == "input" && matches!(self.input_type(id), "submit" | "image"))
            || (node.name == "button" && self.button_type(id) == "submit")
    }

    pub fn button_is_reset(&self, id: NodeId) -> bool {
        let node = &self[id];
        if node.kind != 1 || node.namespace != HTML {
            return false;
        }
        (node.name == "input" && self.input_type(id) == "reset")
            || (node.name == "button" && self.button_type(id) == "reset")
    }

    pub fn is_submit_button(&self, id: NodeId) -> bool {
        self.button_is_submit(id)
    }

    pub fn validate_submitter(
        &self,
        form: NodeId,
        submitter: NodeId,
    ) -> Result<(), FormSubmitError> {
        if !self.button_is_submit(submitter) {
            return Err(FormSubmitError::InvalidSubmitter);
        }
        if self.form_owner(submitter) != Some(form) {
            return Err(FormSubmitError::NotOwned);
        }
        Ok(())
    }

    pub fn form_no_validate(&self, form: NodeId, submitter: Option<NodeId>) -> bool {
        self[form].attr("novalidate").is_some()
            || submitter.is_some_and(|s| self[s].attr("formnovalidate").is_some())
    }

    pub fn control_form_owner(&self, id: NodeId) -> Option<NodeId> {
        self.form_owner(id)
    }

    pub fn is_disabled_control(&self, id: NodeId) -> bool {
        self.disabled(id)
    }

    pub fn label_associated_control(&self, id: NodeId) -> Option<NodeId> {
        self.is_html_tag(id, "label")
            .then(|| self.label_control(id))
            .flatten()
    }

    pub fn snapshot_check_state(
        &self,
        id: NodeId,
    ) -> Option<(Option<bool>, bool, bool, Option<NodeId>)> {
        if !self.is_html_tag(id, "input") {
            return None;
        }
        let kind = self.input_type(id);
        if !matches!(kind, "checkbox" | "radio") {
            return None;
        }
        let f = self[id].form.as_deref();
        let prev_radio = (kind == "radio")
            .then(|| self.radio_key(id))
            .flatten()
            .and_then(|key| {
                self.subtree(self.root(id)).find(|&other| {
                    other != id && self.checked(other) && self.radio_key(other) == Some(key)
                })
            });
        Some((
            f.and_then(|s| s.checked),
            f.is_some_and(|s| s.checked_dirty),
            f.is_some_and(|s| s.indeterminate),
            prev_radio,
        ))
    }

    pub fn pre_activate_toggle(&mut self, id: NodeId) -> bool {
        if !self.is_html_tag(id, "input") {
            return false;
        }
        let kind = self.input_type(id);
        match kind {
            "checkbox" => {
                let next = !self.checked(id);
                let state = self[id].form.get_or_insert_default();
                state.checked = Some(next);
                state.checked_dirty = true;
                state.indeterminate = false;
                self.invalidate_style(id);
                self.bump_form_state();
                true
            }
            "radio" => {
                let state = self[id].form.get_or_insert_default();
                state.checked = Some(true);
                state.checked_dirty = true;
                self.check_radios(&[id], false);
                self.invalidate_style(id);
                self.bump_form_state();
                true
            }
            _ => false,
        }
    }

    pub fn revert_check_state(
        &mut self,
        id: NodeId,
        saved: (Option<bool>, bool, bool, Option<NodeId>),
    ) {
        if !self.contains_id(id) {
            return;
        }
        let (checked, checked_dirty, indeterminate, prev_radio) = saved;
        let state = self[id].form.get_or_insert_default();
        state.checked = checked;
        state.checked_dirty = checked_dirty;
        state.indeterminate = indeterminate;
        self.invalidate_style(id);
        if let Some(prev) = prev_radio
            && self.contains_id(prev)
        {
            let ps = self[prev].form.get_or_insert_default();
            ps.checked = Some(true);
            ps.checked_dirty = true;
            self.invalidate_style(prev);
        }
        self.bump_form_state();
    }

    fn has_datalist_ancestor(&self, id: NodeId) -> bool {
        std::iter::successors(self[id].parent, |&p| self[p].parent)
            .any(|p| self.is_html_tag(p, "datalist"))
    }

    pub fn will_validate(&self, id: NodeId) -> bool {
        let node = &self[id];
        if node.kind != 1 || node.namespace != HTML {
            return false;
        }
        match node.name.as_str() {
            "fieldset" => false,
            "button" => {
                self.button_type(id) == "submit"
                    && !self.disabled(id)
                    && !self.has_datalist_ancestor(id)
            }
            "input" => {
                !matches!(self.input_type(id), "hidden" | "reset" | "button" | "image")
                    && !self.disabled(id)
                    && node.attr("readonly").is_none()
                    && !self.has_datalist_ancestor(id)
            }
            "textarea" => {
                !self.disabled(id)
                    && node.attr("readonly").is_none()
                    && !self.has_datalist_ancestor(id)
            }
            "select" => !self.disabled(id) && !self.has_datalist_ancestor(id),
            _ => false,
        }
    }

    pub fn validity(&self, id: NodeId) -> Validity {
        let mut v = Validity::default();
        let node = &self[id];
        if node.kind != 1 || node.namespace != HTML {
            return v;
        }
        if let Some(f) = node.form.as_deref()
            && !f.custom_validity.is_empty()
        {
            v.custom_error = true;
        }
        let name = node.name.as_str();
        if name == "fieldset" || name == "button" {
            return v;
        }
        if !matches!(name, "input" | "textarea" | "select") {
            return v;
        }
        if self.disabled(id)
            || (matches!(name, "input" | "textarea") && node.attr("readonly").is_some())
        {
            return v;
        }
        let kind = if name == "input" {
            self.input_type(id)
        } else {
            ""
        };
        if name == "input" && matches!(kind, "hidden" | "reset" | "button" | "image" | "submit") {
            return v;
        }
        let required_supported = name != "input" || !matches!(kind, "range" | "color");
        if required_supported && node.attr("required").is_some() {
            v.value_missing = match name {
                "input" if kind == "checkbox" => !self.checked(id),
                "input" if kind == "radio" => {
                    node.attr("name").is_some_and(|n| !n.is_empty())
                        && !self.radio_group_checked(id)
                }
                "select" => match self.options(id).find(|&o| self.selected(o)) {
                    None => true,
                    Some(opt) => self.value(opt).is_empty(),
                },
                _ => self.value(id).is_empty(),
            };
        }
        if name == "input" {
            let val = self.value(id);
            if !val.is_empty() {
                match kind {
                    "email" => {
                        if node.attr("multiple").is_some() {
                            v.type_mismatch = val
                                .split(',')
                                .any(|part| !is_valid_email(part.trim_ascii()));
                        } else {
                            v.type_mismatch = !is_valid_email(&val);
                        }
                    }
                    "url" => {
                        v.type_mismatch = url::Url::parse(&val).is_err();
                    }
                    _ => {}
                }
                if matches!(
                    kind,
                    "text" | "search" | "url" | "tel" | "email" | "password"
                ) && let Some(pat) = node.attr("pattern")
                {
                    if kind == "email" && node.attr("multiple").is_some() {
                        v.pattern_mismatch = val.split(',').any(|part| {
                            !super::pattern::matches_html_pattern(pat, part.trim_ascii())
                        });
                    } else {
                        v.pattern_mismatch = !super::pattern::matches_html_pattern(pat, &val);
                    }
                }
                if matches!(kind, "number" | "range")
                    && let Ok(num) = val.parse::<f64>()
                    && num.is_finite()
                {
                    let min = parse_number_attr(node.attr("min"));
                    let max = parse_number_attr(node.attr("max"));
                    v.range_underflow = min.is_some_and(|m| num < m);
                    v.range_overflow = max.is_some_and(|m| num > m);
                    let step_attr = node.attr("step");
                    if !step_attr.is_some_and(|s| s.eq_ignore_ascii_case("any")) {
                        let step = parse_number_attr(step_attr)
                            .filter(|&s| s > 0.0)
                            .unwrap_or(1.0);
                        let base = min
                            .or_else(|| parse_number_attr(node.attr("value")))
                            .unwrap_or(0.0);
                        let rem = (num - base).abs() % step;
                        let tol = 1e-9 * step.max(1.0);
                        if rem > tol && (step - rem) > tol {
                            v.step_mismatch = true;
                        }
                    }
                }
            }
        }
        v
    }

    pub fn validation_message(&self, id: NodeId) -> String {
        if !self.will_validate(id) {
            return String::new();
        }
        let v = self.validity(id);
        if v.valid() {
            return String::new();
        }
        if v.custom_error
            && let Some(f) = self[id].form.as_deref()
            && !f.custom_validity.is_empty()
        {
            return f.custom_validity.clone();
        }
        if v.value_missing {
            "Please fill out this field.".into()
        } else if v.type_mismatch || v.pattern_mismatch {
            "Please match the requested format.".into()
        } else if v.range_underflow {
            "Value must be greater than or equal to the minimum.".into()
        } else if v.range_overflow {
            "Value must be less than or equal to the maximum.".into()
        } else if v.step_mismatch {
            "Please enter a valid value.".into()
        } else {
            "Invalid value.".into()
        }
    }

    pub fn set_custom_validity(&mut self, id: NodeId, error: &str) {
        self[id].form.get_or_insert_default().custom_validity = error.to_owned();
        self.invalidate_style(id);
        self.bump_form_state();
    }

    pub fn invalid_controls(&self, form: NodeId) -> Vec<NodeId> {
        self.form_controls(form)
            .into_iter()
            .filter(|&id| self.will_validate(id) && !self.validity(id).valid())
            .collect()
    }
}
