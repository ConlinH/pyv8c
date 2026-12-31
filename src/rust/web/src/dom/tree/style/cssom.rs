//! Both style attributes and stylesheet declaration blocks use CSS Syntax's
//! recovery rules. The ordered longhand list also backs CSSOM item()/length.
use super::super::selector::StyleSelector;
use super::{Properties, media::MediaList};
use crate::dom::tree::DomRules;
use cssparser::{
    AtRuleParser, CowRcStr, DeclarationParser, Delimiter, ParseError, Parser, ParserState,
    QualifiedRuleParser, RuleBodyItemParser, RuleBodyParser, StyleSheetParser, parse_important,
};

mod properties;
mod shorthand;
use properties::{GROUPS, css_name, group};
pub(super) use properties::{INITIAL, is_length, names, property};
pub(super) use shorthand::expand;
use shorthand::join;

pub(super) struct StyleRule {
    pub selector: StyleSelector,
    pub(super) source: String,
    pub declaration: Declaration,
}
pub(super) struct MediaRule {
    pub media: MediaList,
    pub rules: Vec<Rule>,
}
pub(super) enum Rule {
    Style(StyleRule),
    Media(MediaRule),
}
struct Rules;
impl<'i> AtRuleParser<'i> for Rules {
    type Prelude = String;
    type AtRule = Rule;
    type Error = ();
    fn parse_prelude(
        &mut self,
        name: CowRcStr<'i>,
        input: &mut Parser<'i>,
    ) -> Result<Self::Prelude, ParseError<()>> {
        if !name.eq_ignore_ascii_case("media") {
            return Err(ParseError::custom(()));
        }
        let start = input.position();
        while input.next_including_whitespace_and_comments().is_ok() {}
        Ok(input.slice_from(start).trim().to_owned())
    }
    fn parse_block(
        &mut self,
        prelude: Self::Prelude,
        _: &ParserState,
        input: &mut Parser<'i>,
    ) -> Result<Self::AtRule, ParseError<()>> {
        let nested = StyleSheetParser::new(input, &mut Rules).flatten().collect();
        Ok(Rule::Media(MediaRule {
            media: MediaList::parse(&prelude),
            rules: nested,
        }))
    }
}
impl QualifiedRuleParser<'_> for Rules {
    type Prelude = (StyleSelector, String);
    type QualifiedRule = Rule;
    type Error = ();
    fn parse_prelude(&mut self, input: &mut Parser<'_>) -> Result<Self::Prelude, ParseError<()>> {
        let start = input.position();
        input.expect_no_error_token()?;
        let source = input.slice_from(start).trim();
        Ok((
            StyleSelector::parse(source).ok_or_else(|| ParseError::custom(()))?,
            source.into(),
        ))
    }
    fn parse_block(
        &mut self,
        (selector, source): Self::Prelude,
        _: &ParserState,
        input: &mut Parser<'_>,
    ) -> Result<Rule, ParseError<()>> {
        Ok(Rule::Style(StyleRule {
            selector,
            source,
            declaration: Declaration::read(input),
        }))
    }
}
pub(super) fn sheet(source: &str) -> Vec<Rule> {
    StyleSheetParser::new(&mut Parser::new(source), &mut Rules)
        .flatten()
        .collect()
}
impl StyleRule {
    pub(super) fn serialize(&self, rules: DomRules) -> String {
        let body = self.declaration.serialize(rules);
        if body.is_empty() {
            format!("{} {{ }}", self.source)
        } else {
            format!("{} {{ {body} }}", self.source)
        }
    }
}

#[derive(Clone, PartialEq)]
pub(super) struct Entry {
    pub name: String,
    pub value: String,
    pub important: bool,
    // Pending substitution is a shorthand until var() has been resolved.
    pub pending: Option<String>,
}
struct Declarations;
impl AtRuleParser<'_> for Declarations {
    type Prelude = ();
    type AtRule = Vec<Entry>;
    type Error = ();
}
impl QualifiedRuleParser<'_> for Declarations {
    type Prelude = ();
    type QualifiedRule = Vec<Entry>;
    type Error = ();
}
impl RuleBodyItemParser<'_, Vec<Entry>, ()> for Declarations {
    fn parse_declarations(&self) -> bool {
        true
    }
    fn parse_qualified(&self) -> bool {
        false
    }
}
impl<'i> DeclarationParser<'i> for Declarations {
    type Declaration = Vec<Entry>;
    type Error = ();
    fn parse_value(
        &mut self,
        name: CowRcStr<'i>,
        input: &mut Parser<'i>,
        _: &ParserState,
    ) -> Result<Vec<Entry>, ParseError<()>> {
        let key = css_name(&name).ok_or_else(|| ParseError::custom(()))?;
        let start = input.position();
        input.parse_until_before(Delimiter::Bang, |p| {
            p.expect_no_error_token().map_err(ParseError::<()>::from)
        })?;
        let value = input.slice_from(start).trim();
        let important = input.try_parse(parse_important).is_ok();
        expand(&key, value, important).ok_or_else(|| ParseError::custom(()))
    }
}

pub(super) fn computed(properties: &Properties, name: &str) -> String {
    let Some(name) = css_name(name) else {
        return String::new();
    };
    if let Some(keys) = group(&name) {
        join(
            &name,
            keys.split_ascii_whitespace()
                .map(|k| properties.get(k).map_or("", String::as_str))
                .collect(),
            false,
        )
    } else {
        properties.get(&name).cloned().unwrap_or_default()
    }
}

#[derive(Default, Clone)]
pub(super) struct Declaration(pub Vec<Entry>);
impl Declaration {
    pub(super) fn parse(text: &str) -> Self {
        Self::read(&mut Parser::new(text))
    }
    fn read(input: &mut Parser<'_>) -> Self {
        let mut result = Self::default();
        for entry in RuleBodyParser::new(input, &mut Declarations)
            .flatten()
            .flatten()
        {
            if let Some(i) = result.0.iter().position(|v| v.name == entry.name) {
                if result.0[i].important && !entry.important {
                    continue;
                }
                result.0.remove(i);
            }
            result.0.push(entry);
        }
        result.0.sort_by_key(|e| e.important);
        result
    }
    fn read_property(&self, key: &str, rules: DomRules) -> Option<(String, bool)> {
        let mut values = Vec::new();
        let mut priority = None;
        let mut pending = false;
        for k in group(key).unwrap_or(key).split_ascii_whitespace() {
            let entry = self.0.iter().find(|e| e.name == k)?;
            if priority
                .replace(entry.important)
                .is_some_and(|p| p != entry.important)
            {
                return None;
            }
            if let Some(source) = &entry.pending {
                if source != key || (!values.is_empty() && !pending) {
                    return None;
                }
                pending = true;
            } else if pending {
                return None;
            }
            values.push(entry.value.as_str());
        }
        let value = if pending {
            values[0].to_owned()
        } else {
            join(key, values, rules.compact_default_border)
        };
        Some((value, priority?))
    }
    pub(super) fn get(&self, key: &str, rules: DomRules) -> String {
        css_name(key)
            .and_then(|k| self.read_property(&k, rules))
            .map(|p| p.0)
            .unwrap_or_default()
    }
    pub(super) fn priority(&self, key: &str, rules: DomRules) -> String {
        if css_name(key)
            .and_then(|k| self.read_property(&k, rules))
            .is_some_and(|p| p.1)
        {
            "important".into()
        } else {
            String::new()
        }
    }
    pub(super) fn set(&mut self, key: &str, value: &str, priority: &str) -> bool {
        let Some(key) = css_name(key) else {
            return false;
        };
        if value.is_empty() {
            return self.remove(&key);
        }
        if !priority.is_empty() && !priority.eq_ignore_ascii_case("important") {
            return false;
        }
        let Some(entries) = expand(&key, value.trim(), !priority.is_empty()) else {
            return false;
        };
        let mut changed = false;
        for entry in entries {
            if let Some(existing) = self.0.iter_mut().find(|v| v.name == entry.name) {
                changed |= *existing != entry;
                *existing = entry;
            } else {
                self.0.push(entry);
                changed = true;
            }
        }
        changed
    }
    pub(super) fn remove(&mut self, key: &str) -> bool {
        let Some(key) = css_name(key) else {
            return false;
        };
        let len = self.0.len();
        let keys = group(&key).unwrap_or(&key);
        self.0
            .retain(|e| !keys.split_ascii_whitespace().any(|k| e.name == k));
        self.0.len() != len
    }
    pub(super) fn serialize(&self, rules: DomRules) -> String {
        self.serialize_block(false, rules)
    }
    /// A partially overridden pending shorthand has no CSSOM value for its
    /// individual longhands. The DOM source also needs to survive reparsing.
    pub(super) fn source(&self, rules: DomRules) -> String {
        self.serialize_block(true, rules)
    }
    fn serialize_block(&self, source: bool, rules: DomRules) -> String {
        let mut written = Vec::new();
        let mut output = String::new();
        if source {
            // Emit a pending shorthand before its overriding longhands. A
            // removed longhand must not be reintroduced when reparsing.
            for entry in &self.0 {
                let Some(group_name) = entry.pending.as_deref() else {
                    continue;
                };
                if written.contains(&group_name) || self.read_property(group_name, rules).is_some()
                {
                    continue;
                }
                let Some(keys) = group(group_name) else {
                    continue;
                };
                if !keys
                    .split_ascii_whitespace()
                    .all(|key| self.0.iter().any(|e| e.name == key))
                {
                    continue;
                }
                written.push(group_name);
                write(&mut output, group_name, &entry.value, entry.important);
            }
        }
        for e in &self.0 {
            if e.pending
                .as_ref()
                .is_some_and(|group| written.contains(&group.as_str()))
            {
                continue;
            }
            let key = e.name.as_str();
            if written.contains(&key) {
                continue;
            }
            let shorthand = GROUPS.iter().find_map(|&(group, keys)| {
                if !keys.split_ascii_whitespace().any(|k| k == key)
                    || keys.split_ascii_whitespace().any(|k| written.contains(&k))
                {
                    return None;
                }
                let (value, _) = self.read_property(group, rules)?;
                if value.is_empty() {
                    return None;
                }
                written.extend(keys.split_ascii_whitespace());
                Some((group, value))
            });
            if let Some((name, value)) = shorthand {
                write(&mut output, name, &value, e.important);
            } else {
                write(
                    &mut output,
                    key,
                    if e.pending.is_some() && !source {
                        ""
                    } else {
                        &e.value
                    },
                    e.important,
                );
            }
        }
        output
    }
}

fn write(output: &mut String, name: &str, value: &str, important: bool) {
    if !output.is_empty() {
        output.push(' ');
    }
    output.push_str(name);
    output.push_str(": ");
    output.push_str(value);
    if important {
        output.push_str(" !important");
    }
    output.push(';');
}

/// CSSOM §2.1 CSS.escape(ident).
pub fn escape(input: &str) -> String {
    let mut chars = input.chars().peekable();
    let Some(first) = chars.peek().copied() else {
        return String::new();
    };
    let len = input.chars().count();
    let mut out = String::with_capacity(input.len());
    for (idx, ch) in input.chars().enumerate() {
        let code = ch as u32;
        if code == 0 {
            out.push('\u{FFFD}');
        } else if (0x0001..=0x001F).contains(&code)
            || code == 0x007F
            || (idx == 0 && ch.is_ascii_digit())
            || (idx == 1 && first == '-' && ch.is_ascii_digit())
        {
            out.push('\\');
            out.push_str(&format!("{code:x} "));
        } else if idx == 0 && len == 1 && ch == '-' {
            out.push_str("\\-");
        } else if code >= 0x0080 || ch == '-' || ch == '_' || ch.is_ascii_alphanumeric() {
            out.push(ch);
        } else {
            out.push('\\');
            out.push(ch);
        }
    }
    out
}

fn check_no_syntax_error(input: &mut Parser<'_>) -> bool {
    while let Ok(tok) = input.next_including_whitespace_and_comments() {
        match tok {
            cssparser::Token::Function(_)
            | cssparser::Token::ParenthesisBlock
            | cssparser::Token::SquareBracketBlock
            | cssparser::Token::CurlyBracketBlock => {
                let ok = input
                    .parse_nested_block(|nested| {
                        if check_no_syntax_error(nested) {
                            Ok(())
                        } else {
                            Err(ParseError::<()>::custom(()))
                        }
                    })
                    .is_ok();
                if !ok {
                    return false;
                }
            }
            tok if tok.is_parse_error() => return false,
            _ => {}
        }
    }
    true
}

fn supports_declaration(property: &str, value: &str, allow_important: bool) -> bool {
    let trimmed = value.trim_matches(|c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c'));
    if trimmed.is_empty() {
        return false;
    }
    let mut p = Parser::new(trimmed);
    if !allow_important {
        let ok = p
            .parse_until_before(Delimiter::Bang, |inner| {
                if check_no_syntax_error(inner) {
                    Ok(())
                } else {
                    Err(ParseError::<()>::custom(()))
                }
            })
            .is_ok();
        if !ok || !p.is_exhausted() {
            return false;
        }
    } else {
        let ok = p
            .parse_until_before(Delimiter::Bang, |inner| {
                if check_no_syntax_error(inner) {
                    Ok(())
                } else {
                    Err(ParseError::<()>::custom(()))
                }
            })
            .is_ok();
        if !ok {
            return false;
        }
        if !p.is_exhausted() && (p.try_parse(parse_important).is_err() || !p.is_exhausted()) {
            return false;
        }
    }
    let value_no_bang = if allow_important {
        let mut p2 = Parser::new(trimmed);
        let start = p2.position();
        let _ = p2.parse_until_before(Delimiter::Bang, |inner| {
            while inner.next().is_ok() {}
            Ok::<_, ParseError<()>>(())
        });
        p2.slice_from(start).trim()
    } else {
        trimmed
    };
    if property.starts_with("--") && property.len() > 2 && !property.contains(char::is_whitespace) {
        return !value_no_bang.is_empty();
    }
    let Some(key) = css_name(property) else {
        return false;
    };
    expand(&key, value_no_bang, false).is_some()
}

pub fn supports_pair(property: &str, value: &str) -> bool {
    supports_declaration(property, value, false)
}

fn parse_supports_in_parens(p: &mut Parser<'_>) -> Result<bool, ()> {
    if !matches!(p.next(), Ok(cssparser::Token::ParenthesisBlock)) {
        return Err(());
    }
    let mut result = false;
    p.parse_nested_block(|inner| {
        inner.skip_whitespace();
        let state = inner.state();
        if let Ok(cond) = inner.try_parse(|q| {
            let v = parse_supports_cond(q).map_err(|_| ParseError::<()>::custom(()))?;
            if q.is_exhausted() {
                Ok(v)
            } else {
                Err(ParseError::<()>::custom(()))
            }
        }) {
            result = cond;
            return Ok(());
        }
        inner.reset(&state);
        let prop = inner
            .expect_ident()
            .map_err(|_| ParseError::<()>::custom(()))?
            .to_string();
        inner
            .expect_colon()
            .map_err(|_| ParseError::<()>::custom(()))?;
        let start = inner.position();
        while inner.next_including_whitespace_and_comments().is_ok() {}
        let val = inner.slice_from(start);
        result = supports_declaration(&prop, val, true);
        Ok(())
    })
    .map_err(|_: ParseError<()>| ())?;
    Ok(result)
}

fn parse_supports_cond(p: &mut Parser<'_>) -> Result<bool, ()> {
    p.skip_whitespace();
    if p.try_parse(|q| q.expect_ident_matching("not")).is_ok() {
        p.skip_whitespace();
        let val = parse_supports_in_parens(p)?;
        return Ok(!val);
    }
    let mut acc = parse_supports_in_parens(p)?;
    let mut op: Option<bool> = None; // true = and, false = or
    loop {
        p.skip_whitespace();
        if p.is_exhausted() {
            break;
        }
        if p.try_parse(|q| q.expect_ident_matching("and")).is_ok() {
            if op == Some(false) {
                return Err(());
            }
            op = Some(true);
            p.skip_whitespace();
            let rhs = parse_supports_in_parens(p)?;
            acc = acc && rhs;
        } else if p.try_parse(|q| q.expect_ident_matching("or")).is_ok() {
            if op == Some(true) {
                return Err(());
            }
            op = Some(false);
            p.skip_whitespace();
            let rhs = parse_supports_in_parens(p)?;
            acc = acc || rhs;
        } else {
            return Err(());
        }
    }
    Ok(acc)
}

pub fn supports_condition(input: &str) -> bool {
    let mut p = Parser::new(input);
    if let Ok(v) = parse_supports_cond(&mut p)
        && p.is_exhausted()
    {
        return v;
    }
    let mut p2 = Parser::new(input);
    p2.skip_whitespace();
    let Ok(prop) = p2.expect_ident() else {
        return false;
    };
    let prop = prop.to_string();
    if p2.expect_colon().is_err() {
        return false;
    }
    let start = p2.position();
    while p2.next_including_whitespace_and_comments().is_ok() {}
    supports_declaration(&prop, p2.slice_from(start), true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn css_escape_and_supports_rules() {
        assert_eq!(escape(""), "");
        assert_eq!(escape("1abc"), "\\31 abc");
        assert_eq!(escape("-1abc"), "-\\31 abc");
        assert_eq!(escape("-"), "\\-");
        assert_eq!(escape("--a"), "--a");
        assert_eq!(escape("a.b#c:d"), "a\\.b\\#c\\:d");
        assert_eq!(escape("a\0b"), "a\u{FFFD}b");
        assert_eq!(escape("\x01\x1f\x7f"), "\\1 \\1f \\7f ");

        assert!(supports_pair("display", "flex"));
        assert!(supports_pair("--foo", "bar"));
        assert!(!supports_pair("--foo", ""));
        assert!(!supports_pair("display", "bogus"));
        assert!(!supports_pair("color", "red !important"));

        assert!(supports_condition("(display: flex)"));
        assert!(supports_condition("display: flex"));
        assert!(supports_condition("not (display: bogus)"));
        assert!(supports_condition("(display: flex) and (color: red)"));
        assert!(supports_condition("(display: bogus) or (color: red)"));
        assert!(!supports_condition("(display: bogus) and (color: red)"));
        assert!(supports_condition("((display: flex))"));
        assert!(supports_condition("(color: red !important)"));
        assert!(!supports_condition("not (display: flex)"));
    }
}
