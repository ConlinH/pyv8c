//! Minimal full-string regex matcher for HTML `pattern` attribute validation.
//! Compiles JavaScript-like patterns with Unicode semantics (no external crate).
//! Returns `true` (no mismatch) on unsupported/invalid syntax per HTML spec.

const MAX_STEPS: usize = 100_000;

#[derive(Clone)]
enum Atom {
    Any, // `.` (excludes \r, \n, \u2028, \u2029)
    Literal(char),
    Class {
        negated: bool,
        items: Vec<ClassItem>,
    },
    Start,
    End,
    Group(Vec<Branch>),
}

#[derive(Clone)]
enum ClassItem {
    Single(char),
    Range(char, char),
    Digit,
    NonDigit,
    Word,
    NonWord,
    Space,
    NonSpace,
}

#[derive(Clone)]
struct Term {
    atom: Atom,
    min: usize,
    max: Option<usize>,
    lazy: bool,
}

#[derive(Clone)]
struct Branch(Vec<Term>);

struct Parser<'a> {
    chars: &'a [char],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }
    fn next(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += 1;
        Some(ch)
    }
    fn parse_alternation(&mut self) -> Result<Vec<Branch>, ()> {
        let mut branches = vec![self.parse_branch()?];
        while self.peek() == Some('|') {
            self.pos += 1;
            branches.push(self.parse_branch()?);
        }
        Ok(branches)
    }
    fn parse_branch(&mut self) -> Result<Branch, ()> {
        let mut terms = Vec::new();
        while let Some(ch) = self.peek() {
            if matches!(ch, '|' | ')') {
                break;
            }
            let atom = match ch {
                '^' => {
                    self.pos += 1;
                    Atom::Start
                }
                '$' => {
                    self.pos += 1;
                    Atom::End
                }
                '.' => {
                    self.pos += 1;
                    Atom::Any
                }
                '(' => {
                    self.pos += 1;
                    if self.peek() == Some('?') {
                        self.pos += 1;
                        if self.next() != Some(':') {
                            return Err(());
                        }
                    }
                    let inner = self.parse_alternation()?;
                    if self.next() != Some(')') {
                        return Err(());
                    }
                    Atom::Group(inner)
                }
                '[' => self.parse_class()?,
                '\\' => self.parse_escape_atom()?,
                '*' | '+' | '?' | ')' => return Err(()),
                other => {
                    self.pos += 1;
                    Atom::Literal(other)
                }
            };
            let (min, max, lazy) = self.parse_quantifier()?;
            terms.push(Term {
                atom,
                min,
                max,
                lazy,
            });
        }
        Ok(Branch(terms))
    }
    fn parse_quantifier(&mut self) -> Result<(usize, Option<usize>, bool), ()> {
        let (min, max) = match self.peek() {
            Some('*') => {
                self.pos += 1;
                (0, None)
            }
            Some('+') => {
                self.pos += 1;
                (1, None)
            }
            Some('?') => {
                self.pos += 1;
                (0, Some(1))
            }
            Some('{') => {
                let save = self.pos;
                self.pos += 1;
                if let Some((lo, hi)) = self.try_parse_brace_range() {
                    (lo, hi)
                } else {
                    self.pos = save;
                    return Ok((1, Some(1), false));
                }
            }
            _ => return Ok((1, Some(1), false)),
        };
        let lazy = if self.peek() == Some('?') {
            self.pos += 1;
            true
        } else {
            false
        };
        Ok((min, max, lazy))
    }
    fn parse_usize(&mut self) -> Option<usize> {
        let start = self.pos;
        let mut val: usize = 0;
        while let Some(ch) = self.peek()
            && ch.is_ascii_digit()
        {
            val = val
                .checked_mul(10)?
                .checked_add((ch as u8 - b'0') as usize)?;
            self.pos += 1;
        }
        (self.pos > start).then_some(val)
    }
    fn try_parse_brace_range(&mut self) -> Option<(usize, Option<usize>)> {
        let lo = self.parse_usize()?;
        match self.next()? {
            '}' => Some((lo, Some(lo))),
            ',' => {
                if self.peek() == Some('}') {
                    self.pos += 1;
                    Some((lo, None))
                } else {
                    let hi = self.parse_usize()?;
                    if self.next()? != '}' || hi < lo {
                        return None;
                    }
                    Some((lo, Some(hi)))
                }
            }
            _ => None,
        }
    }
    fn parse_hex_digits(&mut self, count: usize) -> Result<char, ()> {
        let mut val = 0u32;
        for _ in 0..count {
            let d = self.next().ok_or(())?.to_digit(16).ok_or(())?;
            val = (val << 4) | d;
        }
        char::from_u32(val).ok_or(())
    }
    fn parse_escape_class(&mut self) -> Result<ClassItem, ()> {
        let ch = self.next().ok_or(())?;
        Ok(match ch {
            'd' => ClassItem::Digit,
            'D' => ClassItem::NonDigit,
            'w' => ClassItem::Word,
            'W' => ClassItem::NonWord,
            's' => ClassItem::Space,
            'S' => ClassItem::NonSpace,
            't' => ClassItem::Single('\t'),
            'n' => ClassItem::Single('\n'),
            'r' => ClassItem::Single('\r'),
            'f' => ClassItem::Single('\x0c'),
            'v' => ClassItem::Single('\x0b'),
            'x' => ClassItem::Single(self.parse_hex_digits(2)?),
            'u' if self.peek() == Some('{') => {
                self.pos += 1;
                let mut val = 0u32;
                let mut seen = false;
                while let Some(c) = self.next() {
                    if c == '}' {
                        break;
                    }
                    let d = c.to_digit(16).ok_or(())?;
                    val = val.checked_shl(4).ok_or(())? | d;
                    seen = true;
                }
                if !seen {
                    return Err(());
                }
                ClassItem::Single(char::from_u32(val).ok_or(())?)
            }
            'u' => ClassItem::Single(self.parse_hex_digits(4)?),
            other => ClassItem::Single(other),
        })
    }
    fn parse_escape_atom(&mut self) -> Result<Atom, ()> {
        self.pos += 1; // consume '\\'
        Ok(match self.parse_escape_class()? {
            ClassItem::Single(ch) => Atom::Literal(ch),
            item => Atom::Class {
                negated: false,
                items: vec![item],
            },
        })
    }
    fn parse_class(&mut self) -> Result<Atom, ()> {
        self.pos += 1; // consume '['
        let negated = if self.peek() == Some('^') {
            self.pos += 1;
            true
        } else {
            false
        };
        let mut items = Vec::new();
        while let Some(ch) = self.peek() {
            if ch == ']' {
                self.pos += 1;
                return Ok(Atom::Class { negated, items });
            }
            let first = if ch == '\\' {
                self.pos += 1;
                self.parse_escape_class()?
            } else {
                self.pos += 1;
                ClassItem::Single(ch)
            };
            if self.peek() == Some('-')
                && self.chars.get(self.pos + 1).is_some_and(|&c| c != ']')
                && let ClassItem::Single(lo) = first
            {
                self.pos += 1; // consume '-'
                let second = if self.peek() == Some('\\') {
                    self.pos += 1;
                    self.parse_escape_class()?
                } else {
                    ClassItem::Single(self.next().ok_or(())?)
                };
                if let ClassItem::Single(hi) = second
                    && lo <= hi
                {
                    items.push(ClassItem::Range(lo, hi));
                    continue;
                }
                return Err(());
            }
            items.push(first);
        }
        Err(())
    }
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn matches_class_item(item: &ClassItem, ch: char) -> bool {
    match *item {
        ClassItem::Single(c) => ch == c,
        ClassItem::Range(lo, hi) => (lo..=hi).contains(&ch),
        ClassItem::Digit => ch.is_ascii_digit(),
        ClassItem::NonDigit => !ch.is_ascii_digit(),
        ClassItem::Word => is_word(ch),
        ClassItem::NonWord => !is_word(ch),
        ClassItem::Space => ch.is_whitespace(),
        ClassItem::NonSpace => !ch.is_whitespace(),
    }
}

fn match_atom(atom: &Atom, input: &[char], pos: usize) -> Option<usize> {
    match atom {
        Atom::Start => (pos == 0).then_some(pos),
        Atom::End => (pos == input.len()).then_some(pos),
        Atom::Any => input
            .get(pos)
            .filter(|&&c| !matches!(c, '\r' | '\n' | '\u{2028}' | '\u{2029}'))
            .map(|_| pos + 1),
        Atom::Literal(ch) => input.get(pos).filter(|&&c| c == *ch).map(|_| pos + 1),
        Atom::Class { negated, items } => input
            .get(pos)
            .filter(|&&c| items.iter().any(|it| matches_class_item(it, c)) != *negated)
            .map(|_| pos + 1),
        Atom::Group(_) => None,
    }
}

fn match_branches(
    branches: &[Branch],
    input: &[char],
    pos: usize,
    steps: &mut usize,
    cont: &mut dyn FnMut(usize, &mut usize) -> bool,
) -> bool {
    for branch in branches {
        if match_terms(&branch.0, input, pos, steps, cont) {
            return true;
        }
    }
    false
}

fn match_terms(
    terms: &[Term],
    input: &[char],
    pos: usize,
    steps: &mut usize,
    cont: &mut dyn FnMut(usize, &mut usize) -> bool,
) -> bool {
    *steps += 1;
    if *steps > MAX_STEPS {
        return false;
    }
    let Some((first, rest)) = terms.split_first() else {
        return cont(pos, steps);
    };
    let mut positions = Vec::new();
    match_repeat(first, 0, pos, input, steps, &mut |after, st| {
        positions.push(after);
        let _ = st;
        false
    });
    if !first.lazy {
        positions.reverse();
    }
    for next_pos in positions {
        if match_terms(rest, input, next_pos, steps, cont) {
            return true;
        }
    }
    false
}

fn match_repeat(
    term: &Term,
    count: usize,
    pos: usize,
    input: &[char],
    steps: &mut usize,
    emit: &mut dyn FnMut(usize, &mut usize) -> bool,
) {
    *steps += 1;
    if *steps > MAX_STEPS {
        return;
    }
    if count >= term.min {
        emit(pos, steps);
    }
    if term.max.is_some_and(|m| count >= m) {
        return;
    }
    if let Atom::Group(branches) = &term.atom {
        let mut nexts = Vec::new();
        match_branches(branches, input, pos, steps, &mut |p, _| {
            nexts.push(p);
            false
        });
        for after in nexts {
            if after == pos && count >= term.min {
                continue;
            }
            match_repeat(term, count + 1, after, input, steps, emit);
        }
    } else if let Some(after) = match_atom(&term.atom, input, pos) {
        if after == pos && count >= term.min {
            return;
        }
        match_repeat(term, count + 1, after, input, steps, emit);
    }
}

/// Returns `true` if `value` satisfies `pattern` as a full-string match
/// (i.e. `^(?:pattern)$`), or if `pattern` fails to compile per HTML spec.
pub fn matches_html_pattern(pattern: &str, value: &str) -> bool {
    let pat_chars: Vec<char> = pattern.chars().collect();
    let mut parser = Parser {
        chars: &pat_chars,
        pos: 0,
    };
    let Ok(branches) = parser.parse_alternation() else {
        return true;
    };
    if parser.pos != pat_chars.len() {
        return true;
    }
    let input: Vec<char> = value.chars().collect();
    let mut steps = 0usize;
    match_branches(&branches, &input, 0, &mut steps, &mut |end, _| {
        end == input.len()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn matches_patterns() {
        assert!(matches_html_pattern("[a-z]{3}", "abc"));
        assert!(!matches_html_pattern("[a-z]{3}", "12"));
        assert!(!matches_html_pattern("[a-z]{3}", "abcd"));
        assert!(matches_html_pattern(r"\d{2,4}-\w+", "123-ok_1"));
        assert!(!matches_html_pattern(r"\d{2,4}-\w+", "1-ok"));
        assert!(matches_html_pattern("(?:foo|bar)+", "barfoo"));
        assert!(matches_html_pattern("[unclosed", "anything"));
    }
}
