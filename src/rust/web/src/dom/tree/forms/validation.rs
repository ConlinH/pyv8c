use crate::dom::tree::{HTML, NodeId, Tree};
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
                            !crate::dom::tree::pattern::matches_html_pattern(pat, part.trim_ascii())
                        });
                    } else {
                        v.pattern_mismatch =
                            !crate::dom::tree::pattern::matches_html_pattern(pat, &val);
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
