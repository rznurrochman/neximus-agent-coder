//! A JSON reader that keeps the order of the keys and the numbers as written, for the Pretty view of an answer.
#[derive(Clone, Debug, PartialEq)]
pub enum J {
    Null,
    Bool(bool),
    Num(String),
    Str(String),
    Arr(Vec<J>),
    Obj(Vec<(String, J)>),
}

struct P<'a> {
    b: &'a [u8],
    i: usize,
    depth: usize,
}

impl P<'_> {
    fn ws(&mut self) {
        while self.i < self.b.len() && matches!(self.b[self.i], b' ' | b'\t' | b'\n' | b'\r') {
            self.i += 1;
        }
    }
    fn value(&mut self) -> Option<J> {
        self.ws();
        self.depth += 1;
        if self.depth > 512 {
            return None;
        }
        let v = match *self.b.get(self.i)? {
            b'{' => {
                self.i += 1;
                let mut o = vec![];
                self.ws();
                if self.b.get(self.i) == Some(&b'}') {
                    self.i += 1;
                } else {
                    loop {
                        self.ws();
                        let J::Str(k) = self.string()? else { return None };
                        self.ws();
                        if self.b.get(self.i) != Some(&b':') {
                            return None;
                        }
                        self.i += 1;
                        let v = self.value()?;
                        o.push((k, v));
                        self.ws();
                        match self.b.get(self.i)? {
                            b',' => self.i += 1,
                            b'}' => {
                                self.i += 1;
                                break;
                            }
                            _ => return None,
                        }
                    }
                }
                J::Obj(o)
            }
            b'[' => {
                self.i += 1;
                let mut a = vec![];
                self.ws();
                if self.b.get(self.i) == Some(&b']') {
                    self.i += 1;
                } else {
                    loop {
                        a.push(self.value()?);
                        self.ws();
                        match self.b.get(self.i)? {
                            b',' => self.i += 1,
                            b']' => {
                                self.i += 1;
                                break;
                            }
                            _ => return None,
                        }
                    }
                }
                J::Arr(a)
            }
            b'"' => self.string()?,
            b't' if self.b[self.i..].starts_with(b"true") => {
                self.i += 4;
                J::Bool(true)
            }
            b'f' if self.b[self.i..].starts_with(b"false") => {
                self.i += 5;
                J::Bool(false)
            }
            b'n' if self.b[self.i..].starts_with(b"null") => {
                self.i += 4;
                J::Null
            }
            c if c == b'-' || c.is_ascii_digit() => {
                let s = self.i;
                while self.i < self.b.len() && matches!(self.b[self.i], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9') {
                    self.i += 1;
                }
                J::Num(String::from_utf8_lossy(&self.b[s..self.i]).into_owned())
            }
            _ => return None,
        };
        self.depth -= 1;
        Some(v)
    }
    fn string(&mut self) -> Option<J> {
        if self.b.get(self.i) != Some(&b'"') {
            return None;
        }
        let s = self.i;
        self.i += 1;
        while self.i < self.b.len() {
            match self.b[self.i] {
                b'\\' => self.i += 2,
                b'"' => {
                    self.i += 1;
                    let raw = std::str::from_utf8(&self.b[s..self.i]).ok()?;
                    return serde_json::from_str::<String>(raw).ok().map(J::Str);
                }
                _ => self.i += 1,
            }
        }
        None
    }
}

pub fn parse(text: &str) -> Option<J> {
    let mut p = P { b: text.as_bytes(), i: 0, depth: 0 };
    let v = p.value()?;
    p.ws();
    (p.i == p.b.len()).then_some(v)
}

/// A short form of a value for one line of the tree.
pub fn preview(v: &J) -> String {
    match v {
        J::Null => "null".into(),
        J::Bool(b) => b.to_string(),
        J::Num(n) => n.clone(),
        J::Str(s) => {
            let t: String = s.chars().take(200).collect();
            format!("\"{}{}\"", t.replace('\n', "\\n"), if s.chars().count() > 200 { "…" } else { "" })
        }
        J::Arr(a) => format!("[{}]", a.len()),
        J::Obj(o) => format!("{{{}}}", o.len()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_order_and_numbers() {
        let v = parse(r#" {"z": 1.50, "a": [true, null, "x\"y"], "m": {}} "#).unwrap();
        let J::Obj(o) = &v else { panic!() };
        assert_eq!(o.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(), ["z", "a", "m"]);
        assert_eq!(o[0].1, J::Num("1.50".into()));
        assert_eq!(preview(&o[1].1), "[3]");
        assert_eq!(o[1].1, J::Arr(vec![J::Bool(true), J::Null, J::Str("x\"y".into())]));
        assert!(parse("{\"a\":}").is_none());
        assert!(parse("[1,2] x").is_none());
    }
}
