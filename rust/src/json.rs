//! JSON as the Python engine reads and writes it: the plugins, the cache and the scripts of the users know this form.
use std::fmt::Write;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    /// A whole number with more digits than a computer counts with.
    Big(String),
    Real(f64),
    Text(String),
    List(Vec<Value>),
    /// In the order it was written.
    Map(Vec<(String, Value)>),
}

impl Value {
    pub fn get(&self, name: &str) -> Option<&Value> {
        // The last one counts when a name comes twice.
        if let Value::Map(m) = self { m.iter().rfind(|(n, _)| n == name).map(|(_, v)| v) } else { None }
    }

    /// Puts it in the place of the one with the same name, or at the end.
    pub fn set(&mut self, name: &str, value: Value) {
        let Value::Map(m) = self else { return };
        match m.iter_mut().find(|(n, _)| n == name) {
            Some(place) => place.1 = value,
            None => m.push((name.to_owned(), value)),
        }
    }

    pub fn text(&self) -> Option<&str> {
        if let Value::Text(t) = self { Some(t) } else { None }
    }

    pub fn number(&self) -> Option<f64> {
        match *self {
            Value::Int(n) => Some(n as f64),
            Value::Real(x) => Some(x),
            _ => None,
        }
    }

    pub fn list(&self) -> &[Value] {
        if let Value::List(l) = self { l } else { &[] }
    }

    /// What `if value:` means in Python.
    pub fn is_something(&self) -> bool {
        match self {
            Value::Null => false,
            Value::Bool(b) => *b,
            Value::Int(n) => *n != 0,
            Value::Big(_) => true,
            Value::Real(x) => *x != 0.0,
            Value::Text(t) => !t.is_empty(),
            Value::List(l) => !l.is_empty(),
            Value::Map(m) => !m.is_empty(),
        }
    }

    /// In one line.
    pub fn line(&self) -> String {
        let mut out = String::new();
        self.write(&mut out, None);
        out
    }

    /// With one space for each step inwards.
    pub fn lines(&self) -> String {
        let mut out = String::new();
        self.write(&mut out, Some(0));
        out
    }

    fn write(&self, out: &mut String, depth: Option<usize>) {
        match self {
            Value::Null => out.push_str("null"),
            Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Value::Int(n) => _ = write!(out, "{n}"),
            Value::Big(n) => out.push_str(n),
            Value::Real(x) if x.is_nan() => out.push_str("NaN"),
            Value::Real(x) if x.is_infinite() => out.push_str(if *x > 0.0 { "Infinity" } else { "-Infinity" }),
            Value::Real(x) => out.push_str(&real(*x)),
            Value::Text(t) => quote(out, t),
            Value::List(l) => row(out, depth, ['[', ']'], l, |out, v, depth| v.write(out, depth)),
            Value::Map(m) => row(out, depth, ['{', '}'], m, |out, (name, v), depth| {
                quote(out, name);
                out.push_str(": ");
                v.write(out, depth);
            }),
        }
    }
}

fn row<T>(out: &mut String, depth: Option<usize>, ends: [char; 2], items: &[T], each: impl Fn(&mut String, &T, Option<usize>)) {
    let inside = depth.map(|d| d + 1);
    let step = |out: &mut String, depth: Option<usize>| {
        if let Some(d) = depth {
            out.push('\n');
            out.extend(std::iter::repeat_n(' ', d));
        }
    };
    out.push(ends[0]);
    for (k, item) in items.iter().enumerate() {
        if k > 0 {
            out.push_str(if depth.is_some() { "," } else { ", " });
        }
        step(out, inside);
        each(out, item, inside);
    }
    if !items.is_empty() {
        step(out, depth);
    }
    out.push(ends[1]);
}

fn quote(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if c < ' ' => _ = write!(out, "\\u{:04x}", u32::from(c)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// The shortest digits that give this number again, and its power of ten.
fn shortest(x: f64) -> (String, i32) {
    let parts = |text: &str| text.split_once('e').map_or((text.to_owned(), 0), |(digits, power)| (digits.to_owned(), power.parse().unwrap_or(0)));
    let (short, exact) = (parts(&format!("{x:e}")), parts(&format!("{x:.40e}")));
    // Exactly between two texts of this length Python takes the even one, and the standard library the larger one.
    let (lower, rest) = exact.0.split_at(short.0.len());
    let is_middle = rest.trim_start_matches('.').strip_prefix('5').is_some_and(|r| r.chars().all(|c| c == '0'));
    if is_middle && lower.ends_with(['0', '2', '4', '6', '8']) && format!("{lower}e{}", exact.1).parse() == Ok(x) {
        return (lower.to_owned(), exact.1);
    }
    short
}

/// The shortest text that gives this number again, in the form Python has for it.
pub fn real(x: f64) -> String {
    if !x.is_finite() {
        return if x.is_nan() {
            "NaN"
        } else if x > 0.0 {
            "Infinity"
        } else {
            "-Infinity"
        }
        .to_owned();
    }
    let (digits, power) = shortest(x);
    if !(-4..16).contains(&power) {
        return format!("{digits}e{}{:02}", if power < 0 { '-' } else { '+' }, power.abs());
    }
    let (sign, digits) = digits.strip_prefix('-').map_or(("", &*digits), |d| ("-", d));
    let digits = digits.replace('.', "");
    let distance = power.unsigned_abs() as usize;
    if power < 0 {
        return format!("{sign}0.{}{digits}", "0".repeat(distance - 1));
    }
    let digits = format!("{digits:0<0$}", distance + 1);
    let (whole, rest) = digits.split_at(distance + 1);
    format!("{sign}{whole}.{}", if rest.is_empty() { "0" } else { rest })
}

impl From<&str> for Value {
    fn from(t: &str) -> Value {
        Value::Text(t.to_owned())
    }
}

impl From<String> for Value {
    fn from(t: String) -> Value {
        Value::Text(t)
    }
}

impl From<f64> for Value {
    fn from(x: f64) -> Value {
        Value::Real(x)
    }
}

impl From<bool> for Value {
    fn from(b: bool) -> Value {
        Value::Bool(b)
    }
}

impl From<i64> for Value {
    fn from(n: i64) -> Value {
        Value::Int(n)
    }
}

impl<T: Into<Value>> From<Option<T>> for Value {
    fn from(v: Option<T>) -> Value {
        v.map_or(Value::Null, Into::into)
    }
}

impl<T: Into<Value>> From<Vec<T>> for Value {
    fn from(v: Vec<T>) -> Value {
        Value::List(v.into_iter().map(Into::into).collect())
    }
}

/// A map in the order given.
pub fn map<const N: usize>(items: [(&str, Value); N]) -> Value {
    Value::Map(items.into_iter().map(|(n, v)| (n.to_owned(), v)).collect())
}

/// Deeper than this nobody writes by accident.
const DEEP: usize = 500;

struct Reader<'a> {
    text: &'a [char],
    depth: usize,
}

/// What is wrong, and at which character.
type Wrong = (&'static str, usize);

/// Reads JSON. The error is the sentence Python has for it.
pub fn read(text: &str) -> Result<Value, String> {
    let chars: Vec<char> = text.chars().collect();
    let mut reader = Reader { text: &chars, depth: 0 };
    let mut whole = || -> Result<Value, Wrong> {
        if chars.first() == Some(&'\u{feff}') {
            return Err(("Unexpected UTF-8 BOM (decode using utf-8-sig)", 0));
        }
        let (value, at) = reader.value(reader.skip(0))?;
        let end = reader.skip(at);
        if end == chars.len() { Ok(value) } else { Err(("Extra data", end)) }
    };
    whole().map_err(|(what, at)| {
        let before = &chars[..at.min(chars.len())];
        let line = before.iter().filter(|&&c| c == '\n').count() + 1;
        let column = at - before.iter().rposition(|&c| c == '\n').map_or(0, |k| k + 1) + 1;
        format!("{what}: line {line} column {column} (char {at})")
    })
}

impl Reader<'_> {
    fn at(&self, k: usize) -> Option<char> {
        self.text.get(k).copied()
    }

    fn skip(&self, mut k: usize) -> usize {
        while matches!(self.at(k), Some(' ' | '\t' | '\n' | '\r')) {
            k += 1;
        }
        k
    }

    fn word(&self, k: usize, word: &str) -> bool {
        word.chars().enumerate().all(|(n, c)| self.at(k + n) == Some(c))
    }

    /// The value that begins here, and the place after it.
    fn value(&mut self, k: usize) -> Result<(Value, usize), Wrong> {
        for (word, value) in [
            ("null", Value::Null),
            ("true", Value::Bool(true)),
            ("false", Value::Bool(false)),
            ("NaN", Value::Real(f64::NAN)),
            ("Infinity", Value::Real(f64::INFINITY)),
            ("-Infinity", Value::Real(f64::NEG_INFINITY)),
        ] {
            if self.word(k, word) {
                return Ok((value, k + word.len()));
            }
        }
        match self.at(k) {
            Some('"') => self.quoted(k + 1).map(|(t, end)| (Value::Text(t), end)),
            Some('{' | '[') if self.depth >= DEEP => Err(("Too deep", k)),
            Some(open @ ('{' | '[')) => {
                self.depth += 1;
                let found = if open == '{' { self.map(k + 1) } else { self.list(k + 1) };
                self.depth -= 1;
                found
            }
            _ => self.number(k),
        }
    }

    fn map(&mut self, k: usize) -> Result<(Value, usize), Wrong> {
        let (mut k, mut all) = (self.skip(k), Vec::new());
        if self.at(k) == Some('}') {
            return Ok((Value::Map(all), k + 1));
        }
        loop {
            if self.at(k) != Some('"') {
                return Err(("Expecting property name enclosed in double quotes", k));
            }
            let (name, end) = self.quoted(k + 1)?;
            k = self.skip(end);
            if self.at(k) != Some(':') {
                return Err(("Expecting ':' delimiter", k));
            }
            let (value, end) = self.value(self.skip(k + 1))?;
            all.push((name, value));
            k = self.skip(end);
            if self.at(k) == Some('}') {
                return Ok((Value::Map(all), k + 1));
            }
            k = self.comma(k, '}', "Illegal trailing comma before end of object")?;
        }
    }

    fn list(&mut self, k: usize) -> Result<(Value, usize), Wrong> {
        let (mut k, mut all) = (self.skip(k), Vec::new());
        if self.at(k) == Some(']') {
            return Ok((Value::List(all), k + 1));
        }
        loop {
            let (value, end) = self.value(k)?;
            all.push(value);
            k = self.skip(end);
            if self.at(k) == Some(']') {
                return Ok((Value::List(all), k + 1));
            }
            k = self.comma(k, ']', "Illegal trailing comma before end of array")?;
        }
    }

    fn comma(&self, k: usize, close: char, trailing: &'static str) -> Result<usize, Wrong> {
        if self.at(k) != Some(',') {
            return Err(("Expecting ',' delimiter", k));
        }
        let next = self.skip(k + 1);
        if self.at(next) == Some(close) { Err((trailing, k)) } else { Ok(next) }
    }

    fn number(&self, k: usize) -> Result<(Value, usize), Wrong> {
        let digits = |mut k: usize| {
            while self.at(k).is_some_and(|c| c.is_ascii_digit()) {
                k += 1;
            }
            k
        };
        let first = if self.at(k) == Some('-') { k + 1 } else { k };
        let mut end = if self.at(first) == Some('0') { first + 1 } else { digits(first) };
        if end == first {
            return Err(("Expecting value", k));
        }
        let whole = end;
        if self.at(end) == Some('.') && digits(end + 1) > end + 1 {
            end = digits(end + 1);
        }
        if matches!(self.at(end), Some('e' | 'E')) {
            let from = if matches!(self.at(end + 1), Some('+' | '-')) { end + 2 } else { end + 1 };
            if digits(from) > from {
                end = digits(from);
            }
        }
        let text: String = self.text[k..end].iter().collect();
        let value = if end > whole {
            Value::Real(text.parse().map_err(|_| ("Expecting value", k))?)
        } else {
            text.parse().map(Value::Int).unwrap_or(Value::Big(text))
        };
        Ok((value, end))
    }

    /// The text behind a quotation mark, up to the next one.
    fn quoted(&self, begin: usize) -> Result<(String, usize), Wrong> {
        const OPEN: &str = "Unterminated string starting at";
        let (mut out, mut k) = (String::new(), begin);
        loop {
            match self.at(k) {
                None => return Err((OPEN, begin - 1)),
                Some('"') => return Ok((out, k + 1)),
                Some(c) if c < ' ' => return Err(("Invalid control character at", k)),
                Some('\\') => {
                    let Some(c) = self.at(k + 1) else { return Err((OPEN, begin - 1)) };
                    if c == 'u' {
                        let (c, end) = self.escaped(k)?;
                        out.push(c);
                        k = end;
                        continue;
                    }
                    out.push(match c {
                        '"' | '\\' | '/' => c,
                        'b' => '\u{8}',
                        'f' => '\u{c}',
                        'n' => '\n',
                        'r' => '\r',
                        't' => '\t',
                        _ => return Err(("Invalid \\escape", k)),
                    });
                    k += 2;
                }
                Some(c) => {
                    out.push(c);
                    k += 1;
                }
            }
        }
    }

    /// `\uXXXX`, or two of them for one character. A half of one becomes the mark for unknown characters.
    fn escaped(&self, k: usize) -> Result<(char, usize), Wrong> {
        const WHAT: &str = "Invalid \\uXXXX escape";
        let four = |k: usize| -> Result<u32, Wrong> {
            if k + 6 > self.text.len() {
                return Err((WHAT, k + 1));
            }
            (2..6).try_fold(0, |v, n| Some(v * 16 + self.at(k + n)?.to_digit(16)?)).ok_or((WHAT, k + 1))
        };
        let high = four(k)?;
        if (0xd800..0xdc00).contains(&high) && k + 12 < self.text.len() && self.at(k + 6) == Some('\\') && self.at(k + 7) == Some('u') {
            let low = four(k + 6)?;
            if (0xdc00..0xe000).contains(&low) {
                let both = 0x10000 + ((high - 0xd800) << 10) + (low - 0xdc00);
                return Ok((char::from_u32(both).unwrap_or('\u{fffd}'), k + 12));
            }
        }
        Ok((char::from_u32(high).unwrap_or('\u{fffd}'), k + 6))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_look_as_in_python() {
        let pairs = [(0.0, "0.0"), (-0.0, "-0.0"), (1.0, "1.0"), (0.1, "0.1"), (1e15, "1000000000000000.0"), (1e16, "1e+16"), (1.5e-5, "1.5e-05")];
        let more = [(0.0001, "0.0001"), (-0.00123, "-0.00123"), (123456789.125, "123456789.125"), (-2.5e-300, "-2.5e-300"), (5e-324, "5e-324")];
        // As near to one short number as to the next: the even one.
        let middle = [(5709779110220018.0 / 8.0, "713722388777502.2"), (5709779110220022.0 / 8.0, "713722388777502.8")];
        for (x, text) in pairs.into_iter().chain(more).chain(middle) {
            assert_eq!(real(x), text);
        }
    }

    #[test]
    fn written_and_read_again() {
        let v = map([
            ("a", Value::Null),
            ("ب", vec![Value::Int(-3), Value::Real(0.5), Value::Bool(true)].into()),
            ("c", "\"\\\n\u{1}é".into()),
            ("d", Value::List(Vec::new())),
        ]);
        assert_eq!(v.line(), "{\"a\": null, \"ب\": [-3, 0.5, true], \"c\": \"\\\"\\\\\\n\\u0001é\", \"d\": []}");
        assert_eq!(v.lines(), "{\n \"a\": null,\n \"ب\": [\n  -3,\n  0.5,\n  true\n ],\n \"c\": \"\\\"\\\\\\n\\u0001é\",\n \"d\": []\n}");
        assert_eq!(read(&v.line()), Ok(v.clone()));
        assert_eq!(read(&v.lines()), Ok(v));
        assert_eq!(read("\"\\ud83d\\ude00 \\ud83d \""), Ok(Value::Text("😀 \u{fffd} ".into())));
    }

    #[test]
    fn mistakes_are_named_as_in_python() {
        for (text, wrong) in [
            ("", "Expecting value: line 1 column 1 (char 0)"),
            ("{\"a\": 1,}", "Illegal trailing comma before end of object: line 1 column 8 (char 7)"),
            ("{\n\"a\" 1}", "Expecting ':' delimiter: line 2 column 5 (char 6)"),
            ("{a", "Expecting property name enclosed in double quotes: line 1 column 2 (char 1)"),
            ("[1 2]", "Expecting ',' delimiter: line 1 column 4 (char 3)"),
            ("[1] 2", "Extra data: line 1 column 5 (char 4)"),
            ("\"abc", "Unterminated string starting at: line 1 column 1 (char 0)"),
            ("\"\\u0041", "Unterminated string starting at: line 1 column 1 (char 0)"),
            ("\"\\u004", "Invalid \\uXXXX escape: line 1 column 3 (char 2)"),
            ("\"\\x\"", "Invalid \\escape: line 1 column 2 (char 1)"),
        ] {
            assert_eq!(read(text), Err(wrong.to_owned()));
        }
        assert!(read(&"[".repeat(100_000)).is_err());
    }
}
