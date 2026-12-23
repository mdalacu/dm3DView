//! The entities of a STEP file (ISO 10303-21): found once, read when asked for. Strings,
//! comments and non-ASCII text are tolerated wherever the standard's own tokenizer would stop.

use rustc_hash::FxHashMap;

/// One attribute of an entity.
#[derive(Clone, Debug, PartialEq)]
pub enum V<'a> {
    Ref(u32),
    Num(f64),
    Str(&'a [u8]),
    /// `.T.`, `.MILLI.`…, without the dots.
    Enum(&'a str),
    List(Vec<V<'a>>),
    /// A value with its type, `LENGTH_MEASURE(25.4)`.
    Typed(&'a str, Vec<V<'a>>),
    /// `$` or `*`.
    None,
}

impl<'a> V<'a> {
    pub fn id(&self) -> Option<u32> {
        match self {
            V::Ref(i) => Some(*i),
            _ => None,
        }
    }

    pub fn num(&self) -> Option<f64> {
        match self {
            V::Num(x) => Some(*x),
            V::Typed(_, v) => v.first()?.num(),
            _ => None,
        }
    }

    pub fn list(&self) -> &[V<'a>] {
        match self {
            V::List(v) => v,
            _ => &[],
        }
    }

    /// `.T.`; anything else is false.
    pub fn yes(&self) -> bool {
        matches!(self, V::Enum("T"))
    }

    pub fn ids(&self) -> impl Iterator<Item = u32> + '_ {
        self.list().iter().filter_map(V::id)
    }

    pub fn nums(&self) -> Vec<f64> {
        self.list().iter().filter_map(V::num).collect()
    }
}

/// An entity: its type and attributes, several of them for a complex one.
#[derive(Clone, Debug)]
pub struct Ent<'a>(pub Vec<(&'a str, Vec<V<'a>>)>);

impl<'a> Ent<'a> {
    pub fn part(&self, name: &str) -> Option<&[V<'a>]> {
        self.0
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, a)| a.as_slice())
    }

    pub fn has(&self, name: &str) -> bool {
        self.0.iter().any(|(n, _)| *n == name)
    }

    /// Type and attributes of a simple entity (the first of a complex one).
    pub fn first(&self) -> (&'a str, &[V<'a>]) {
        self.0.first().map_or(("", &[]), |(n, a)| (*n, a))
    }
}

pub struct File<'a> {
    data: &'a [u8],
    /// Where each entity's text starts, after the `=`.
    at: FxHashMap<u32, usize>,
}

struct Lexer<'a> {
    d: &'a [u8],
    i: usize,
}

fn word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

impl<'a> Lexer<'a> {
    fn space(&mut self) {
        while let Some(&b) = self.d.get(self.i) {
            if b.is_ascii_whitespace() {
                self.i += 1;
            } else if b == b'/' && self.d.get(self.i + 1) == Some(&b'*') {
                self.i += 2;
                while self.i < self.d.len()
                    && !(self.d[self.i] == b'*' && self.d.get(self.i + 1) == Some(&b'/'))
                {
                    self.i += 1;
                }
                self.i += 2;
            } else {
                break;
            }
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.space();
        self.d.get(self.i).copied()
    }

    fn take(&mut self, f: impl Fn(u8) -> bool) -> &'a str {
        let s = self.i.min(self.d.len());
        while self.d.get(self.i).is_some_and(|&b| f(b)) {
            self.i += 1;
        }
        std::str::from_utf8(&self.d[s..self.i.max(s)]).unwrap_or("")
    }

    /// The text up to the closing quote; a doubled quote is part of it.
    fn string(&mut self) -> &'a [u8] {
        self.i += 1;
        let s = self.i;
        while let Some(&b) = self.d.get(self.i) {
            if b == b'\'' {
                if self.d.get(self.i + 1) == Some(&b'\'') {
                    self.i += 1;
                } else {
                    break;
                }
            }
            self.i += 1;
        }
        let e = self.i.min(self.d.len());
        self.i += 1;
        &self.d[s..e]
    }

    fn value(&mut self, depth: usize) -> Option<V<'a>> {
        if depth > 64 {
            return None;
        }
        Some(match self.peek()? {
            b'#' => {
                self.i += 1;
                V::Ref(self.take(|b| b.is_ascii_digit()).parse().ok()?)
            }
            b'\'' => V::Str(self.string()),
            b'"' => {
                self.i += 1;
                self.take(|b| b != b'"');
                self.i += 1;
                V::None
            }
            b'(' => V::List(self.args(depth + 1)?),
            b'$' | b'*' => {
                self.i += 1;
                V::None
            }
            // An enumeration; numbers never start with a dot.
            b'.' => {
                self.i += 1;
                let e = self.take(word);
                self.i += 1;
                V::Enum(e)
            }
            b'+' | b'-' | b'0'..=b'9' => V::Num(
                self.take(|b| b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.' | b'E' | b'e'))
                    .parse()
                    .ok()?,
            ),
            b if word(b) => {
                let n = self.take(word);
                self.space();
                V::Typed(n, self.args(depth + 1)?)
            }
            _ => return None,
        })
    }

    /// "(…, …)".
    fn args(&mut self, depth: usize) -> Option<Vec<V<'a>>> {
        if self.peek()? != b'(' {
            return None;
        }
        self.i += 1;
        let mut out = Vec::new();
        loop {
            match self.peek()? {
                b')' => {
                    self.i += 1;
                    return Some(out);
                }
                b',' => self.i += 1,
                _ => out.push(self.value(depth)?),
            }
        }
    }
}

impl<'a> File<'a> {
    pub fn new(data: &'a [u8]) -> File<'a> {
        let mut at = FxHashMap::default();
        let mut l = Lexer { d: data, i: 0 };
        // Every "#n =" outside strings and comments, in whatever section.
        while let Some(b) = l.peek() {
            match b {
                b'#' => {
                    l.i += 1;
                    let id = l.take(|b| b.is_ascii_digit()).parse::<u32>();
                    if l.peek() == Some(b'=') {
                        l.i += 1;
                        if let Ok(id) = id {
                            at.insert(id, l.i);
                        }
                    }
                }
                b'\'' => {
                    l.string();
                }
                _ => l.i += 1,
            }
        }
        File { data, at }
    }

    pub fn ent(&self, id: u32) -> Option<Ent<'a>> {
        let mut l = Lexer {
            d: self.data,
            i: *self.at.get(&id)?,
        };
        if l.peek()? == b'(' {
            l.i += 1;
            let mut parts = Vec::new();
            while l.peek()? != b')' {
                let n = l.take(word);
                if n.is_empty() {
                    return None;
                }
                parts.push((n, l.args(0)?));
            }
            Some(Ent(parts))
        } else {
            let n = l.take(word);
            Some(Ent(vec![(n, l.args(0)?)]))
        }
    }

    /// The entities whose type is one of `names`, or that hold such a part, by number.
    pub fn all(&self, names: &[&str]) -> Vec<(u32, Ent<'a>)> {
        let mut v: Vec<(u32, Ent)> = self
            .at
            .iter()
            .filter(|&(_, &i)| {
                let mut l = Lexer { d: self.data, i };
                l.peek() == Some(b'(') || names.contains(&l.take(word))
            })
            .filter_map(|(&id, _)| Some((id, self.ent(id)?)))
            .filter(|(_, e)| names.iter().any(|n| e.has(n)))
            .collect();
        v.sort_unstable_by_key(|(id, _)| *id);
        v
    }

    pub fn is_empty(&self) -> bool {
        self.at.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entities() {
        let t = b"HEADER; FILE_NAME('#9=X(1)'); /* #8=Y(); */ DATA;\n\
            #1=A('it''s \xc4',(#2,-3.E-05,$),.T.,LENGTH_MEASURE(25.4));\n\
            #2 = (B(1) C() D((#1,#1)));/* c */#3=\nE /*x*/ (*, 7);";
        let f = File::new(t);
        let (n, a) = {
            let e = f.ent(1).unwrap();
            (e.first().0, e.first().1.to_vec())
        };
        assert_eq!(n, "A");
        assert_eq!(a[1].list()[1], V::Num(-3e-5));
        assert!(a[2].yes());
        assert_eq!(a[3].num(), Some(25.4));
        let e = f.ent(2).unwrap();
        assert!(e.has("C"));
        assert_eq!(e.part("D").unwrap()[0].ids().collect::<Vec<_>>(), [1, 1]);
        assert_eq!(
            f.ent(3).unwrap().first(),
            ("E", &[V::None, V::Num(7.0)][..])
        );
        assert!(f.ent(8).is_none() && f.ent(9).is_none());
        assert_eq!(f.all(&["D"]).len(), 1);
    }
}
