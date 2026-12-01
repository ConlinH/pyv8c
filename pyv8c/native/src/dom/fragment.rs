type View<'a> = &'a [u8];
#[derive(Default)]
pub struct Token<'a> {
    pub kind: u8,
    pub value: View<'a>,
    pub offset: usize,
    pub first: usize,
    pub count: usize,
    pub closed: bool,
}

struct Cursor<'a> {
    s: &'a [u8],
    pos: usize,
}
impl<'a> Cursor<'a> {
    fn peek(&self) -> Option<u8> {
        self.s.get(self.pos).copied()
    }
    fn eat(&mut self, byte: u8) -> bool {
        if self.peek() != Some(byte) {
            return false;
        }
        self.pos += 1;
        true
    }
    fn space(&mut self) -> bool {
        let start = self.pos;
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r' | 12)) {
            self.pos += 1;
        }
        self.pos != start
    }
    fn name(&mut self) -> Option<View<'a>> {
        let start = self.pos;
        while self
            .peek()
            .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b':' | b'.'))
        {
            self.pos += 1;
        }
        (1..=127)
            .contains(&(self.pos - start))
            .then(|| self.s[start..self.pos].into())
    }
    fn text(&mut self, stop: u8) -> Option<View<'a>> {
        let start = self.pos;
        while let Some(c) = self.peek() {
            if c == stop {
                break;
            }
            if matches!(c, b'&' | 0) {
                return None;
            }
            self.pos += 1;
        }
        Some(self.s[start..self.pos].into())
    }
    fn token(&mut self, attrs: &mut Vec<(View<'a>, View<'a>)>) -> Option<Token<'a>> {
        let mut t = Token {
            offset: self.pos,
            first: attrs.len(),
            ..Default::default()
        };
        if !self.eat(b'<') {
            t.kind = 2;
            t.value = self.text(b'<')?;
            return Some(t);
        }
        let closing = self.eat(b'/');
        if !self.peek()?.is_ascii_alphabetic() {
            return None;
        }
        t.value = self.name()?;
        if closing {
            t.kind = 1;
            self.space();
            return self.eat(b'>').then_some(t);
        }
        loop {
            let spaced = self.space();
            if self.eat(b'>') {
                return Some(t);
            }
            if self.eat(b'/') {
                t.closed = true;
                return self.eat(b'>').then_some(t);
            }
            if !spaced {
                return None;
            }
            let name = self.name()?;
            let end = self.pos;
            self.space();
            let value = if self.eat(b'=') {
                self.space();
                match self.peek()? {
                    q @ (b'\'' | b'"') => {
                        self.pos += 1;
                        let v = self.text(q)?;
                        if !self.eat(q) {
                            return None;
                        }
                        v
                    }
                    _ => {
                        let v = self.name()?;
                        if self.peek() == Some(b'/') {
                            return None;
                        }
                        v
                    }
                }
            } else {
                self.pos = end;
                View::default()
            };
            if attrs.len() == 4096 {
                return None;
            }
            attrs.push((name, value));
            t.count += 1;
        }
    }
}

pub const LIMIT: usize = 1024;
pub fn scan(s: &[u8], pos: usize) -> (Vec<Token<'_>>, Vec<(View<'_>, View<'_>)>, usize, bool) {
    let mut cursor = Cursor { s, pos };
    let mut tokens = Vec::new();
    let mut attrs = Vec::new();
    while cursor.pos < s.len() && tokens.len() < LIMIT {
        let start = cursor.pos;
        let Some(token) = cursor.token(&mut attrs) else {
            return (tokens, attrs, start, true);
        };
        tokens.push(token);
    }
    (tokens, attrs, cursor.pos, false)
}
