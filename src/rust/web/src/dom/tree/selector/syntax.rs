//! CSS syntax choices for DOM queries. Tokenization, combinators, escaping,
//! selector lists and structural pseudo-classes are handled by selectors.
use crate::primitives::exception::DomException;
use cssparser::{CowRcStr, ParseError, ParseErrorKind, Parser, ToCss, Token};
use precomputed_hash::PrecomputedHash;
use selectors::{
    SelectorList,
    parser::{self, ParseRelative, SelectorParseErrorKind},
};
use std::{
    borrow::Cow,
    fmt,
    hash::{DefaultHasher, Hash, Hasher},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Syntax;

#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub(super) struct Name(Box<str>);

impl From<&str> for Name {
    fn from(s: &str) -> Self {
        Self(s.into())
    }
}
impl AsRef<str> for Name {
    fn as_ref(&self) -> &str {
        &self.0
    }
}
impl ToCss for Name {
    fn to_css<W: fmt::Write>(&self, out: &mut W) -> fmt::Result {
        cssparser::serialize_identifier(&self.0, out)
    }
}
impl PrecomputedHash for Name {
    fn precomputed_hash(&self) -> u32 {
        let mut hash = DefaultHasher::new();
        self.0.hash(&mut hash);
        hash.finish() as u32
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Attr(Box<str>);

impl From<&str> for Attr {
    fn from(s: &str) -> Self {
        Self(s.into())
    }
}
impl AsRef<str> for Attr {
    fn as_ref(&self) -> &str {
        &self.0
    }
}
impl ToCss for Attr {
    fn to_css<W: fmt::Write>(&self, out: &mut W) -> fmt::Result {
        cssparser::serialize_string(&self.0, out)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct State {
    pub name: Box<str>,
    pub argument: Option<Box<str>>,
}

impl parser::NonTSPseudoClass for State {
    fn is_active_or_hover(&self) -> bool {
        matches!(&*self.name, "active" | "hover")
    }
    fn is_user_action_state(&self) -> bool {
        self.is_active_or_hover()
            || matches!(&*self.name, "focus" | "focus-visible" | "focus-within")
    }
}
impl ToCss for State {
    fn to_css<W: fmt::Write>(&self, out: &mut W) -> fmt::Result {
        write!(out, ":{}", self.name)?;
        if let Some(argument) = &self.argument {
            out.write_char('(')?;
            cssparser::serialize_identifier(argument, out)?;
            out.write_char(')')?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Pseudo(Box<str>);

impl parser::PseudoElement for Pseudo {
    fn is_before_or_after(&self) -> bool {
        matches!(&*self.0, "before" | "after")
    }
    fn valid_after_before_or_after(&self) -> bool {
        &*self.0 == "marker"
    }
}

impl ToCss for Pseudo {
    fn to_css<W: fmt::Write>(&self, out: &mut W) -> fmt::Result {
        write!(out, "::{}", self.0)
    }
}

impl parser::SelectorImpl for Syntax {
    type ExtraMatchingData<'a> = ();
    type AttrValue = Attr;
    type Identifier = Name;
    type LocalName = Name;
    type BorrowedLocalName = Name;
    type NamespacePrefix = Name;
    type NamespaceUrl = Name;
    type BorrowedNamespaceUrl = Name;
    type NonTSPseudoClass = State;
    type PseudoElement = Pseudo;
}

pub(super) enum Error {
    Invalid,
    Unsupported,
}

impl From<SelectorParseErrorKind> for Error {
    fn from(_: SelectorParseErrorKind) -> Self {
        Self::Invalid
    }
}

impl<'i> parser::Parser<'i> for Syntax {
    type Impl = Syntax;
    type Error = Error;

    fn parse_nth_child_of(&self) -> bool {
        true
    }
    fn parse_is_and_where(&self) -> bool {
        true
    }
    fn parse_has(&self) -> bool {
        true
    }
    fn parse_host(&self) -> bool {
        true
    }
    fn parse_part(&self) -> bool {
        true
    }
    fn parse_slotted(&self) -> bool {
        true
    }
    fn parse_parent_selector(&self) -> bool {
        true
    }
    fn is_is_alias(&self, name: &str) -> bool {
        name.eq_ignore_ascii_case("-webkit-any")
    }

    fn parse_non_ts_pseudo_class(&self, name: CowRcStr<'i>) -> Result<State, ParseError<Error>> {
        let name = name.to_ascii_lowercase();
        match name.as_str() {
            "link"
            | "any-link"
            | "-webkit-any-link"
            | "visited"
            | "defined"
            | "enabled"
            | "disabled"
            | "checked"
            | "indeterminate"
            | "default"
            | "required"
            | "optional"
            | "placeholder-shown"
            | "read-only"
            | "read-write"
            | "valid"
            | "invalid"
            | "autofill"
            | "-webkit-autofill"
            | "user-valid"
            | "user-invalid"
            | "focus"
            | "focus-visible"
            | "focus-within"
            | "hover"
            | "active"
            | "target"
            | "fullscreen"
            | "-webkit-full-screen"
            | "modal"
            | "popover-open"
            | "open"
            | "current"
            | "past"
            | "future"
            | "-webkit-drag"
            | "-webkit-full-screen-ancestor"
            | "xr-overlay"
            | "interest-source"
            | "interest-target"
            | "picture-in-picture"
            | "active-view-transition" => Ok(State {
                name: name.into(),
                argument: None,
            }),
            "in-range" | "out-of-range" => Err(ParseError::custom(Error::Unsupported)),
            _ => Err(ParseError::custom(Error::Invalid)),
        }
    }

    fn parse_non_ts_functional_pseudo_class(
        &self,
        name: CowRcStr<'i>,
        input: &mut Parser<'i>,
        _: bool,
    ) -> Result<State, ParseError<Error>> {
        let name = name.to_ascii_lowercase();
        match name.as_str() {
            "lang" | "dir" | "state" => {
                let argument = input.expect_ident()?.to_ascii_lowercase().into();
                Ok(State {
                    name: name.into(),
                    argument: Some(argument),
                })
            }
            "host-context" => {
                // A light-tree query never matches a host, but its argument
                // must still be a valid compound selector.
                let inner = parser::Selector::parse(self, input)?;
                if inner.has_pseudo_element()
                    || inner
                        .iter_raw_match_order()
                        .any(|part| part.as_combinator().is_some())
                {
                    return Err(ParseError::custom(Error::Invalid));
                }
                Ok(State {
                    name: name.into(),
                    argument: None,
                })
            }
            "active-view-transition-type" => Err(ParseError::custom(Error::Unsupported)),
            _ => Err(ParseError::custom(Error::Invalid)),
        }
    }

    fn parse_pseudo_element(&self, name: CowRcStr<'i>) -> Result<Pseudo, ParseError<Error>> {
        let name = name.to_ascii_lowercase();
        if matches!(
            name.as_str(),
            "before"
                | "after"
                | "first-letter"
                | "first-line"
                | "marker"
                | "selection"
                | "placeholder"
                | "file-selector-button"
                | "backdrop"
                | "cue"
                | "grammar-error"
                | "spelling-error"
                | "target-text"
                | "view-transition"
                | "details-content"
                | "checkmark"
                | "column"
                | "search-text"
                | "picker-icon"
                | "scroll-marker"
                | "scroll-marker-group"
        ) || name.starts_with("-webkit-")
        {
            Ok(Pseudo(name.into()))
        } else {
            Err(ParseError::custom(Error::Invalid))
        }
    }

    fn parse_functional_pseudo_element(
        &self,
        name: CowRcStr<'i>,
        input: &mut Parser<'i>,
    ) -> Result<Pseudo, ParseError<Error>> {
        let name = name.to_ascii_lowercase();
        match name.as_str() {
            "highlight" => Ok(Pseudo(
                format!("highlight({})", input.expect_ident()?).into(),
            )),
            "cue"
            | "picker"
            | "view-transition-group"
            | "view-transition-image-pair"
            | "view-transition-old"
            | "view-transition-new"
            | "scroll-button" => Err(ParseError::custom(Error::Unsupported)),
            _ => Err(ParseError::custom(Error::Invalid)),
        }
    }
}

// Chromium 145/154 reject the explicit case-sensitive flag, which selectors
// accepts unconditionally. Invalidate only that attribute's operator so the
// library still handles forgiving lists (:is/:where) and strict ones (:not).
// parse_nested_block enforces cssparser's nesting limit.
fn restrict_flags(
    input: &mut Parser<'_>,
    source: &mut Cow<'_, str>,
) -> Result<(), ParseError<Error>> {
    use Token::*;
    while let Ok(token) = input.next() {
        match token {
            Function(_) => input.parse_nested_block(|args| restrict_flags(args, source))?,
            SquareBracketBlock => input.parse_nested_block(|attr| {
                while let Ok(token) = attr.next() {
                    if matches!(
                        token,
                        Delim('=')
                            | IncludeMatch
                            | DashMatch
                            | PrefixMatch
                            | SuffixMatch
                            | SubstringMatch
                    ) {
                        let end = attr.position().byte_index();
                        if attr.expect_ident_or_string().is_ok()
                            && attr.expect_ident_matching("s").is_ok()
                        {
                            // All attribute operators end with ASCII '='. Keep byte offsets stable.
                            source.to_mut().replace_range(end - 1..end, "?");
                        }
                    }
                }
                Ok::<_, ParseError<Error>>(())
            })?,
            _ => {}
        }
    }
    Ok(())
}

fn parse_list(source: &str) -> Result<SelectorList<Syntax>, ParseError<Error>> {
    let mut filtered = Cow::Borrowed(source);
    if source.contains('[') && source.contains('=') && source.contains(['s', 'S', '\\']) {
        restrict_flags(&mut Parser::new(source), &mut filtered)?;
    }
    SelectorList::parse(&Syntax, &mut Parser::new(&filtered), ParseRelative::No)
}

pub(super) fn stylesheet(source: &str) -> Option<SelectorList<Syntax>> {
    parse_list(source).ok()
}

pub(super) fn parse(
    source: &str,
    owner: &str,
    key: &str,
) -> Result<SelectorList<Syntax>, DomException> {
    parse_list(source).map_err(|error| {
        let (name, reason) = match error.kind {
            ParseErrorKind::Custom(Error::Unsupported) => ("NotSupportedError", "is not supported"),
            _ => ("SyntaxError", "is not a valid selector"),
        };
        DomException::new(
            format!("Failed to execute '{key}' on '{owner}': '{source}' {reason}."),
            name.into(),
        )
    })
}
