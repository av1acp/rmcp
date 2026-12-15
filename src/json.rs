// Tiny JSON (no deps)
#[derive(Clone, Debug)]
pub enum J { Null, Bool(bool), Num(f64), Str(String), Arr(Vec<J>), Obj(Vec<(String, J)>) }

impl J {
    pub fn get(&self, k: &str) -> Option<&J> {
        if let J::Obj(o) = self { o.iter().find(|(n, _)| n == k).map(|(_, v)| v) } else { None }
    }
    pub fn str(&self, k: &str) -> Option<&str> { match self.get(k) { Some(J::Str(s)) => Some(s), _ => None } }
    pub fn num(&self, k: &str) -> Option<f64> {
        match self.get(k) { Some(J::Num(n)) => Some(*n), Some(J::Str(s)) => s.parse().ok(), _ => None }
    }
    pub fn flag(&self, k: &str) -> bool {
        match self.get(k) { Some(J::Bool(b)) => *b, Some(J::Str(s)) => s == "true", _ => false }
    }
    pub fn parse(s: &str) -> Option<J> {
        let mut p = P { b: s.as_bytes(), i: 0, d: 0 };
        let v = p.value()?;
        p.ws();
        if p.i == p.b.len() { Some(v) } else { None }
    }
    pub fn dump(&self) -> String { let mut s = String::new(); self.w(&mut s); s }
    fn w(&self, o: &mut String) {
        match self {
            J::Null => o.push_str("null"),
            J::Bool(b) => o.push_str(if *b { "true" } else { "false" }),
            J::Num(n) => {
                if !n.is_finite() { o.push_str("null") }
                else if n.fract() == 0.0 && n.abs() < 9e15 { o.push_str(&(*n as i64).to_string()) }
                else { o.push_str(&n.to_string()) }
            }
            J::Str(s) => esc(s, o),
            J::Arr(a) => {
                o.push('[');
                for (i, v) in a.iter().enumerate() { if i > 0 { o.push(',') } v.w(o) }
                o.push(']')
            }
            J::Obj(a) => {
                o.push('{');
                for (i, (k, v)) in a.iter().enumerate() { if i > 0 { o.push(',') } esc(k, o); o.push(':'); v.w(o) }
                o.push('}')
            }
        }
    }
}

fn esc(s: &str, o: &mut String) {
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 32 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
}

struct P<'a> { b: &'a [u8], i: usize, d: u32 }
impl P<'_> {
    fn ws(&mut self) { while self.i < self.b.len() && self.b[self.i].is_ascii_whitespace() { self.i += 1 } }
    fn eat(&mut self, c: u8) -> bool {
        self.ws();
        if self.b.get(self.i) == Some(&c) { self.i += 1; true } else { false }
    }
    fn value(&mut self) -> Option<J> {
        self.ws();
        self.d += 1;
        if self.d > 64 { return None }
        let r = match *self.b.get(self.i)? {
            b'{' => {
                self.i += 1;
                let mut o = Vec::new();
                if !self.eat(b'}') {
                    loop {
                        self.ws();
                        let k = self.string()?;
                        if !self.eat(b':') { return None }
                        o.push((k, self.value()?));
                        if self.eat(b'}') { break }
                        if !self.eat(b',') { return None }
                    }
                }
                J::Obj(o)
            }
            b'[' => {
                self.i += 1;
                let mut a = Vec::new();
                if !self.eat(b']') {
                    loop {
                        a.push(self.value()?);
                        if self.eat(b']') { break }
                        if !self.eat(b',') { return None }
                    }
                }
                J::Arr(a)
            }
            b'"' => J::Str(self.string()?),
            _ => {
                let st = self.i;
                while self.i < self.b.len() && !b",]} \t\r\n".contains(&self.b[self.i]) { self.i += 1 }
                match std::str::from_utf8(&self.b[st..self.i]).ok()? {
                    "true" => J::Bool(true),
                    "false" => J::Bool(false),
                    "null" => J::Null,
                    n => J::Num(n.parse().ok()?),
                }
            }
        };
        self.d -= 1;
        Some(r)
    }
    fn hex4(&mut self) -> Option<u32> {
        let h = std::str::from_utf8(self.b.get(self.i..self.i + 4)?).ok()?;
        self.i += 4;
        u32::from_str_radix(h, 16).ok()
    }
    fn string(&mut self) -> Option<String> {
        if self.b.get(self.i) != Some(&b'"') { return None }
        self.i += 1;
        let mut out = Vec::new();
        loop {
            let c = *self.b.get(self.i)?;
            self.i += 1;
            match c {
                b'"' => break,
                b'\\' => {
                    let e = *self.b.get(self.i)?;
                    self.i += 1;
                    let ch = match e {
                        b'n' => '\n', b't' => '\t', b'r' => '\r', b'b' => '\u{8}', b'f' => '\u{c}',
                        b'u' => {
                            let mut u = self.hex4()?;
                            if (0xD800..0xDC00).contains(&u) && self.b.get(self.i..self.i + 2) == Some(&b"\\u"[..]) {
                                self.i += 2;
                                let l = self.hex4()?;
                                u = 0x10000 + ((u - 0xD800) << 10) + (l.wrapping_sub(0xDC00) & 0x3ff);
                            }
                            char::from_u32(u).unwrap_or('\u{fffd}')
                        }
                        x => x as char,
                    };
                    out.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
                }
                c => out.push(c),
            }
        }
        String::from_utf8(out).ok()
    }
}

#[macro_export]
macro_rules! obj {
    ($($k:expr => $v:expr),* $(,)?) => { $crate::json::J::Obj(vec![$(($k.to_string(), $crate::json::J::from($v))),*]) };
}
impl From<&str> for J { fn from(s: &str) -> J { J::Str(s.into()) } }
impl From<String> for J { fn from(s: String) -> J { J::Str(s) } }
impl From<bool> for J { fn from(b: bool) -> J { J::Bool(b) } }
impl From<f64> for J { fn from(n: f64) -> J { J::Num(n) } }
impl From<u64> for J { fn from(n: u64) -> J { J::Num(n as f64) } }
impl From<Vec<J>> for J { fn from(a: Vec<J>) -> J { J::Arr(a) } }
