//! Item metadata (spec 14): the document a stack carries next to its item,
//! with a reader and a writer for the JSON the official server uses.
//!
//! The reader accepts what the official `/give --metadata` accepts: JSON
//! with single or double quotes, unquoted names, numbers (32 bit, 64 bit
//! or double by their size and shape), `NaN` and `Infinity`, `undefined`,
//! the extended forms for numbers, dates and object ids, and a few shell
//! functions, and it fails with the same messages. The writer prints the
//! relaxed extended form on one line (`{"a": 1, "b": [1, 2]}`), as the
//! official server sends it to clients. A lossless text form (every number
//! tagged) keeps a document in a saved inventory.

use std::fmt::Write as _;

/// One value of a document.
#[derive(Clone, Debug)]
pub enum Value {
    Null,
    Undefined,
    Bool(bool),
    Int32(i32),
    Int64(i64),
    Double(f64),
    Str(String),
    /// Milliseconds since 1970.
    Date(i64),
    ObjectId([u8; 12]),
    Array(Vec<Value>),
    Doc(Doc),
}

impl PartialEq for Value {
    fn eq(&self, o: &Value) -> bool {
        match (self, o) {
            (Value::Null, Value::Null) | (Value::Undefined, Value::Undefined) => true,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Int32(a), Value::Int32(b)) => a == b,
            (Value::Int64(a), Value::Int64(b)) => a == b,
            // Java's `Double.compare`: NaN equals NaN, 0.0 differs from -0.0.
            (Value::Double(a), Value::Double(b)) => {
                (a.is_nan() && b.is_nan()) || a.to_bits() == b.to_bits()
            }
            (Value::Str(a), Value::Str(b)) => a == b,
            (Value::Date(a), Value::Date(b)) => a == b,
            (Value::ObjectId(a), Value::ObjectId(b)) => a == b,
            (Value::Array(a), Value::Array(b)) => a == b,
            (Value::Doc(a), Value::Doc(b)) => a == b,
            _ => false,
        }
    }
}

/// A document: names in the order they were first written, each once. Two
/// documents are equal when they hold the same names with equal values,
/// whatever the order.
#[derive(Clone, Debug, Default)]
pub struct Doc(Vec<(String, Value)>);

impl PartialEq for Doc {
    fn eq(&self, o: &Doc) -> bool {
        self.0.len() == o.0.len() && self.0.iter().all(|(k, v)| o.get(k) == Some(v))
    }
}

impl Doc {
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    /// Sets a name; one that exists keeps its place.
    pub fn insert(&mut self, key: String, v: Value) {
        match self.0.iter_mut().find(|(k, _)| *k == key) {
            Some(e) => e.1 = v,
            None => self.0.push((key, v)),
        }
    }

    /// The JSON clients are sent.
    pub fn to_json(&self) -> String {
        let mut s = String::new();
        write_doc(&mut s, self, false);
        s
    }

    /// A text that [`parse`] reads back to an equal document.
    pub fn to_exact(&self) -> String {
        let mut s = String::new();
        write_doc(&mut s, self, true);
        s
    }
}

// ---------------------------------------------------------------------
// Writer

/// Java's `Double.toString`.
pub fn java_double(d: f64) -> String {
    if d.is_nan() {
        return "NaN".into();
    }
    if d.is_infinite() {
        return if d > 0.0 { "Infinity" } else { "-Infinity" }.into();
    }
    if d == 0.0 {
        return if d.is_sign_negative() { "-0.0" } else { "0.0" }.into();
    }
    let sign = if d < 0.0 { "-" } else { "" };
    let a = d.abs();
    let e = format!("{a:e}");
    let (mant, exp) = e.split_once('e').unwrap_or((&e, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let digits: String = mant.chars().filter(|c| *c != '.').collect();
    if (1.0e-3..1.0e7).contains(&a) {
        if exp >= 0 {
            let int_len = exp as usize + 1;
            let mut int = digits.clone();
            while int.len() < int_len {
                int.push('0');
            }
            let frac = if digits.len() > int_len {
                &digits[int_len..]
            } else {
                "0"
            };
            format!("{sign}{}.{frac}", &int[..int_len])
        } else {
            format!("{sign}0.{}{digits}", "0".repeat((-exp - 1) as usize))
        }
    } else {
        let rest = if digits.len() > 1 { &digits[1..] } else { "0" };
        format!("{sign}{}.{rest}E{exp}", &digits[..1])
    }
}

/// A date as the writer prints it: ISO text from 1970 to the end of 9999.
fn iso(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let milli = ms.rem_euclid(1000);
    let days = secs.div_euclid(86400);
    let t = secs.rem_euclid(86400);
    // Civil date from the day number.
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    let mut s = format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}",
        t / 3600,
        t % 3600 / 60,
        t % 60
    );
    if milli != 0 {
        let f = format!("{milli:03}");
        s.push('.');
        s.push_str(f.trim_end_matches('0'));
    }
    s.push('Z');
    s
}

/// The milliseconds of a date text (spec 14, "Dates in text").
fn parse_iso(t: &str) -> Option<i64> {
    let b = t.as_bytes();
    let num = |a: usize, n: usize| -> Option<i64> {
        let s = t.get(a..a + n)?;
        s.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| s.parse().ok())?
    };
    if b.len() < 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let (y, mo, d) = (num(0, 4)?, num(5, 2)?, num(8, 2)?);
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let month_days = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if !(1..=12).contains(&mo) || d < 1 || d > month_days[mo as usize - 1] {
        return None;
    }
    let (mut h, mut mi, mut s, mut milli, mut off) = (0, 0, 0, 0, 0);
    if b.len() > 10 {
        if b[10] != b'T' || b.len() < 17 || b[13] != b':' {
            return None;
        }
        h = num(11, 2)?;
        mi = num(14, 2)?;
        let mut i = 16;
        if b.get(i) == Some(&b':') {
            s = num(i + 1, 2)?;
            i += 3;
            if b.get(i) == Some(&b'.') {
                let end = (i + 1..b.len())
                    .find(|&k| !b[k].is_ascii_digit())
                    .unwrap_or(b.len());
                if end == i + 1 {
                    return None;
                }
                let f = format!("{:0<3}", &t[i + 1..end]);
                milli = f[..3].parse().ok()?;
                i = end;
            }
        }
        if h > 23 || mi > 59 || s > 59 {
            return None;
        }
        off = match &t[i..] {
            "Z" => 0,
            o if o.len() == 6
                && (o.starts_with('+') || o.starts_with('-'))
                && o.as_bytes()[3] == b':' =>
            {
                let v = num(i + 1, 2)? * 3600 + num(i + 4, 2)? * 60;
                if o.starts_with('-') { -v } else { v }
            }
            _ => return None,
        };
    }
    // Day number from the civil date.
    let yy = if mo <= 2 { y - 1 } else { y };
    let era = yy.div_euclid(400);
    let yoe = yy.rem_euclid(400);
    let mp = if mo > 2 { mo - 3 } else { mo + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some(((days * 86400 + h * 3600 + mi * 60 + s - off) * 1000) + milli)
}

/// Whether the writer escapes a UTF-16 unit as `\uXXXX` (control and
/// format characters, separators, private use, surrogates).
fn escaped_unit(u: u16) -> bool {
    matches!(u,
        0..=0x1f | 0x7f..=0x9f | 0xad | 0x600..=0x605 | 0x61c | 0x6dd | 0x70f | 0x180e
        | 0x200b..=0x200f | 0x2028..=0x202e | 0x2060..=0x206f | 0xd800..=0xf8ff | 0xfeff
        | 0xfff9..=0xfffb)
}

fn write_str(out: &mut String, s: &str) {
    out.push('"');
    for u in s.encode_utf16() {
        match u {
            0x22 => out.push_str("\\\""),
            0x5c => out.push_str("\\\\"),
            0x08 => out.push_str("\\b"),
            0x0c => out.push_str("\\f"),
            0x0a => out.push_str("\\n"),
            0x0d => out.push_str("\\r"),
            0x09 => out.push_str("\\t"),
            u if escaped_unit(u) => {
                let _ = write!(out, "\\u{u:04x}");
            }
            u => {
                // Whole characters are copied as they are.
                if let Some(c) = char::from_u32(u as u32) {
                    out.push(c);
                }
            }
        }
    }
    out.push('"');
}

fn write_doc(out: &mut String, d: &Doc, exact: bool) {
    out.push('{');
    for (i, (k, v)) in d.0.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        write_str(out, k);
        out.push_str(": ");
        write_value(out, v, exact);
    }
    out.push('}');
}

fn write_value(out: &mut String, v: &Value, exact: bool) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Undefined => out.push_str("{\"$undefined\": true}"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Int32(i) if exact => {
            let _ = write!(out, "{{\"$numberInt\": \"{i}\"}}");
        }
        Value::Int32(i) => {
            let _ = write!(out, "{i}");
        }
        Value::Int64(i) if exact => {
            let _ = write!(out, "{{\"$numberLong\": \"{i}\"}}");
        }
        Value::Int64(i) => {
            let _ = write!(out, "{i}");
        }
        Value::Double(d) if exact || !d.is_finite() => {
            let _ = write!(out, "{{\"$numberDouble\": \"{}\"}}", java_double(*d));
        }
        Value::Double(d) => out.push_str(&java_double(*d)),
        Value::Str(s) => write_str(out, s),
        Value::Date(ms) if !exact && (0..=253_402_300_799_999).contains(ms) => {
            let _ = write!(out, "{{\"$date\": \"{}\"}}", iso(*ms));
        }
        Value::Date(ms) => {
            let _ = write!(out, "{{\"$date\": {{\"$numberLong\": \"{ms}\"}}}}");
        }
        Value::ObjectId(b) => {
            let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
            let _ = write!(out, "{{\"$oid\": \"{hex}\"}}");
        }
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_value(out, x, exact);
            }
            out.push(']');
        }
        Value::Doc(d) => write_doc(out, d, exact),
    }
}

// ---------------------------------------------------------------------
// Reader (grammar: spec 14, "Reading a document")

type Res<T> = Result<T, String>;

/// Java's rules for the integer parsers: an optional sign, then digits of
/// the radix, nothing else.
fn java_int(s: &str, radix: u32) -> Option<i64> {
    let (neg, digits) = match s.as_bytes().first()? {
        b'-' => (true, &s[1..]),
        b'+' => (false, &s[1..]),
        _ => (false, s),
    };
    if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
        return None;
    }
    let v = i128::from_str_radix(digits, radix).ok()?;
    i64::try_from(if neg { -v } else { v }).ok()
}

/// Java's `Double.parseDouble` for the plain forms (no hexadecimal floats).
fn java_parse_double(s: &str) -> Option<f64> {
    let t = s.trim_matches(|c: char| c <= ' ');
    let (neg, rest) = match t.as_bytes().first()? {
        b'-' => (true, &t[1..]),
        b'+' => (false, &t[1..]),
        _ => (false, t),
    };
    let v = match rest {
        "NaN" => f64::NAN,
        "Infinity" => f64::INFINITY,
        _ => {
            let body = rest.strip_suffix(['f', 'F', 'd', 'D']).unwrap_or(rest);
            let plain = body
                .chars()
                .all(|c| c.is_ascii_digit() || ".eE+-".contains(c));
            if !plain || !body.chars().any(|c| c.is_ascii_digit()) {
                return None;
            }
            body.parse::<f64>().ok()?
        }
    };
    Some(if neg { -v } else { v })
}

fn object_id(s: &str) -> Res<[u8; 12]> {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() != 24 {
        return Err("state should be: hexString has 24 characters".into());
    }
    let mut out = [0u8; 12];
    for (i, o) in out.iter_mut().enumerate() {
        let digit = |c: char| {
            c.to_digit(16)
                .ok_or_else(|| format!("invalid hexadecimal character: [{c}]"))
        };
        *o = (digit(chars[i * 2])? * 16 + digit(chars[i * 2 + 1])?) as u8;
    }
    Ok(out)
}

fn not_a_document(kind: &str) -> String {
    format!(
        "readStartDocument can only be called when CurrentBSONType is DOCUMENT, not when CurrentBSONType is {kind}."
    )
}

/// The `$` names that make a document a single value.
const EXTENDED: [&str; 6] = [
    "$numberInt",
    "$numberLong",
    "$numberDouble",
    "$date",
    "$oid",
    "$undefined",
];

/// What the text of a number turned out to be, shown the way messages do.
fn show_number(v: &Value) -> String {
    match v {
        Value::Int32(i) => i.to_string(),
        Value::Int64(i) => i.to_string(),
        Value::Double(d) => java_double(*d),
        _ => String::new(),
    }
}

/// A cursor over the text (UTF-16 units, like the positions in messages).
struct Reader {
    s: Vec<u16>,
    at: usize,
}

impl Reader {
    fn new(text: &str) -> Self {
        Self {
            s: text.encode_utf16().collect(),
            at: 0,
        }
    }

    fn ch(&self) -> Option<char> {
        self.s.get(self.at).and_then(|&u| char::from_u32(u as u32))
    }

    fn skip_white(&mut self) {
        while let Some(&u) = self.s.get(self.at) {
            let white = char::from_u32(u as u32).is_some_and(|c| c.is_whitespace())
                || matches!(u, 0x1c..=0x1f);
            if !white {
                break;
            }
            self.at += 1;
        }
    }

    /// The next character after the white space, not taken.
    fn peek(&mut self) -> Option<char> {
        self.skip_white();
        self.ch()
    }

    /// Takes the next character if it is `c`.
    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(c) {
            self.at += 1;
            true
        } else {
            false
        }
    }

    fn starts_word(c: char) -> bool {
        c == '$' || c == '_' || c.is_alphabetic()
    }

    /// The text of the next item as a message shows it, leaving the cursor
    /// where it was. A character that starts nothing fails as input.
    fn found(&mut self) -> Res<String> {
        let save = self.at;
        let r = self.found_here();
        self.at = save;
        r
    }

    fn found_here(&mut self) -> Res<String> {
        let Some(c) = self.peek() else {
            return Ok("<eof>".into());
        };
        match c {
            '"' | '\'' => self.string(),
            '-' | '0'..='9' => Ok(show_number(&self.number()?)),
            c if Self::starts_word(c) => Ok(self.word()),
            '{' | '}' | '[' | ']' | '(' | ')' | ':' | ',' => Ok(c.to_string()),
            _ => Err(format!(
                "Invalid JSON input. Position: {}. Character: '{c}'.",
                self.at + 1
            )),
        }
    }

    fn word(&mut self) -> String {
        let from = self.at;
        self.at += 1;
        while self
            .ch()
            .is_some_and(|c| c == '$' || c == '_' || c.is_alphanumeric())
        {
            self.at += 1;
        }
        String::from_utf16_lossy(&self.s[from..self.at])
    }

    /// A quoted string; the cursor is on its opening quote.
    fn string(&mut self) -> Res<String> {
        let quote = self.s[self.at];
        self.at += 1;
        let mut out: Vec<u16> = Vec::new();
        loop {
            let Some(&u) = self.s.get(self.at) else {
                return Err("End of file in JSON string.".into());
            };
            self.at += 1;
            if u == quote {
                return Ok(String::from_utf16_lossy(&out));
            }
            if u != b'\\' as u16 {
                out.push(u);
                continue;
            }
            let Some(&e) = self.s.get(self.at) else {
                return Err("End of file in JSON string.".into());
            };
            self.at += 1;
            let simple = match char::from_u32(e as u32) {
                Some(c @ ('\'' | '"' | '\\' | '/')) => Some(c as u16),
                Some('b') => Some(8),
                Some('f') => Some(12),
                Some('n') => Some(10),
                Some('r') => Some(13),
                Some('t') => Some(9),
                _ => None,
            };
            if let Some(u) = simple {
                out.push(u);
            } else if e == b'u' as u16 {
                if self.s.len() - self.at < 4 {
                    self.at = self.s.len();
                    return Err("Trying to read past EOF.".into());
                }
                let hex = String::from_utf16_lossy(&self.s[self.at..self.at + 4]);
                self.at += 4;
                let v = java_int(&hex, 16)
                    .ok_or_else(|| format!("For input string: \"{hex}\" under radix 16"))?;
                out.push(v as u16);
            } else {
                return Err(format!(
                    "Invalid escape sequence in JSON string '\\{}'.",
                    String::from_utf16_lossy(&[e])
                ));
            }
        }
    }

    /// Whether a number may end here.
    fn number_ends(&self) -> bool {
        self.ch()
            .is_none_or(|c| matches!(c, ',' | '}' | ']' | ')') || c.is_whitespace())
    }

    fn digits(&mut self) -> bool {
        let from = self.at;
        while self.ch().is_some_and(|c| c.is_ascii_digit()) {
            self.at += 1;
        }
        self.at > from
    }

    /// A number; the cursor is on its `-` or first digit.
    fn number(&mut self) -> Res<Value> {
        const BAD: &str = "Invalid JSON number";
        let from = self.at;
        let negative = self.ch() == Some('-');
        if negative {
            self.at += 1;
            if self.ch() == Some('I') {
                for want in "Infinity".chars() {
                    if self.ch() != Some(want) {
                        return Err(BAD.into());
                    }
                    self.at += 1;
                }
                return if self.number_ends() {
                    Ok(Value::Double(f64::NEG_INFINITY))
                } else {
                    Err(BAD.into())
                };
            }
        }
        if !self.digits() {
            return Err(BAD.into());
        }
        let mut double = false;
        if self.ch() == Some('.') {
            double = true;
            self.at += 1;
            if !self.digits() {
                return Err(BAD.into());
            }
        }
        if matches!(self.ch(), Some('e' | 'E')) {
            double = true;
            self.at += 1;
            if matches!(self.ch(), Some('+' | '-')) {
                self.at += 1;
            }
            if !self.digits() {
                return Err(BAD.into());
            }
        }
        if !self.number_ends() {
            return Err(BAD.into());
        }
        let text = String::from_utf16_lossy(&self.s[from..self.at]);
        if double {
            return Ok(Value::Double(text.parse().unwrap_or(f64::NAN)));
        }
        let v = java_int(&text, 10).ok_or_else(|| format!("For input string: \"{text}\""))?;
        Ok(match i32::try_from(v) {
            Ok(i) => Value::Int32(i),
            Err(_) => Value::Int64(v),
        })
    }

    /// Takes the punctuation `c` or fails naming the kind of item `name`.
    fn expect(&mut self, c: char, name: &str) -> Res<()> {
        if self.eat(c) {
            return Ok(());
        }
        Err(format!(
            "JSON reader expected token type '{name}' but found '{}'.",
            self.found()?
        ))
    }

    fn expect_string(&mut self) -> Res<String> {
        if matches!(self.peek(), Some('"' | '\'')) {
            return self.string();
        }
        Err(format!(
            "JSON reader expected a string but found '{}'.",
            self.found()?
        ))
    }

    /// A member name, or `None` at the closing brace.
    fn member_name(&mut self) -> Res<Option<String>> {
        match self.peek() {
            Some('}') => {
                self.at += 1;
                Ok(None)
            }
            Some('"' | '\'') => Ok(Some(self.string()?)),
            Some(c) if Self::starts_word(c) => Ok(Some(self.word())),
            _ => Err(format!(
                "JSON reader was expecting a name but found '{}'.",
                self.found()?
            )),
        }
    }

    /// The members of a document, the `{` taken.
    fn members(&mut self) -> Res<Doc> {
        let mut doc = Doc::default();
        let mut first = true;
        loop {
            if !first {
                self.eat(',');
            }
            first = false;
            let Some(name) = self.member_name()? else {
                return Ok(doc);
            };
            if !self.eat(':') {
                return Err(format!(
                    "JSON reader was expecting ':' but found '{}'.",
                    self.found()?
                ));
            }
            let v = self.value()?;
            doc.insert(name, v);
        }
    }

    fn elements(&mut self) -> Res<Vec<Value>> {
        let mut out = Vec::new();
        loop {
            self.eat(',');
            if self.eat(']') {
                return Ok(out);
            }
            out.push(self.value()?);
        }
    }

    fn value(&mut self) -> Res<Value> {
        match self.peek() {
            Some('"' | '\'') => Ok(Value::Str(self.string()?)),
            Some('-' | '0'..='9') => self.number(),
            Some('[') => {
                self.at += 1;
                Ok(Value::Array(self.elements()?))
            }
            Some('{') => {
                self.at += 1;
                self.object()
            }
            Some(c) if Self::starts_word(c) => {
                let w = self.word();
                self.word_value(w)
            }
            _ => Err(format!(
                "JSON reader was expecting a value but found '{}'.",
                self.found()?
            )),
        }
    }

    fn word_value(&mut self, w: String) -> Res<Value> {
        Ok(match w.as_str() {
            "NaN" => Value::Double(f64::NAN),
            "Infinity" => Value::Double(f64::INFINITY),
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            "null" => Value::Null,
            "undefined" => Value::Undefined,
            "NumberInt" | "NumberLong" | "ISODate" | "ObjectId" => return self.call(&w),
            _ => {
                return Err(format!(
                    "JSON reader was expecting a value but found '{w}'."
                ));
            }
        })
    }

    /// The inside of a `{` in a value position: an extended form or a
    /// document.
    fn object(&mut self) -> Res<Value> {
        let save = self.at;
        if let Ok(Some(name)) = self.member_name()
            && EXTENDED.contains(&name.as_str())
        {
            return self.extended(&name);
        }
        self.at = save;
        Ok(Value::Doc(self.members()?))
    }

    fn extended(&mut self, name: &str) -> Res<Value> {
        self.expect(':', "COLON")?;
        let v = match name {
            "$oid" => Value::ObjectId(object_id(&self.expect_string()?)?),
            "$numberInt" => {
                let s = self.expect_string()?;
                match java_int(&s, 10).and_then(|v| i32::try_from(v).ok()) {
                    Some(i) => Value::Int32(i),
                    None => {
                        return Err(format!(
                            "Exception converting value '{s}' to type java.lang.Integer"
                        ));
                    }
                }
            }
            "$numberLong" => Value::Int64(self.long_text()?),
            "$numberDouble" => {
                let s = self.expect_string()?;
                match java_parse_double(&s) {
                    Some(d) => Value::Double(d),
                    None => {
                        return Err(format!(
                            "Exception converting value '{s}' to type java.lang.Double"
                        ));
                    }
                }
            }
            "$date" => Value::Date(self.date_value()?),
            _ => {
                // `$undefined`: only `true`.
                let ok = self.peek().is_some_and(Self::starts_word) && {
                    let save = self.at;
                    let w = self.word();
                    self.at = save;
                    w == "true"
                };
                if !ok {
                    return Err(format!(
                        "JSON reader requires $undefined to have the value of true but found '{}'.",
                        self.found()?
                    ));
                }
                self.word();
                Value::Undefined
            }
        };
        self.expect('}', "END_OBJECT")?;
        Ok(v)
    }

    /// A string holding a 64 bit integer.
    fn long_text(&mut self) -> Res<i64> {
        let s = self.expect_string()?;
        java_int(&s, 10)
            .ok_or_else(|| format!("Exception converting value '{s}' to type java.lang.Long"))
    }

    /// What `$date` holds: milliseconds, a date text or a `$numberLong`.
    fn date_value(&mut self) -> Res<i64> {
        match self.peek() {
            Some('"' | '\'') => {
                let s = self.string()?;
                parse_iso(&s).ok_or_else(|| "Failed to parse string as a date".to_string())
            }
            Some('-' | '0'..='9') => {
                let at = self.at;
                match self.number()? {
                    Value::Int32(i) => Ok(i as i64),
                    Value::Int64(i) => Ok(i),
                    other => {
                        self.at = at;
                        Err(format!(
                            "JSON reader expected an integer or string but found '{}'.",
                            show_number(&other)
                        ))
                    }
                }
            }
            Some('{') => {
                self.at += 1;
                let Some(name) = self.member_name()? else {
                    return Err("JSON reader was expecting a name but found '}'.".into());
                };
                if name != "$numberLong" {
                    return Err(format!(
                        "JSON reader was expecting a name but found '{name}'."
                    ));
                }
                self.expect(':', "COLON")?;
                let ms = self.long_text()?;
                self.expect('}', "END_OBJECT")?;
                Ok(ms)
            }
            _ => Err(format!(
                "JSON reader expected an integer or string but found '{}'.",
                self.found()?
            )),
        }
    }

    /// `NumberInt(…)`, `NumberLong(…)`, `ISODate(…)`, `ObjectId(…)`.
    fn call(&mut self, name: &str) -> Res<Value> {
        self.expect('(', "LEFT_PAREN")?;
        let v = match name {
            "NumberInt" | "NumberLong" => {
                let wide = name == "NumberLong";
                match self.peek() {
                    Some('"' | '\'') => {
                        let s = self.string()?;
                        let n =
                            java_int(&s, 10).ok_or_else(|| format!("For input string: \"{s}\""))?;
                        match i32::try_from(n) {
                            Ok(i) if !wide => Value::Int32(i),
                            _ if wide => Value::Int64(n),
                            _ => return Err(format!("For input string: \"{s}\"")),
                        }
                    }
                    Some('-' | '0'..='9') => {
                        let n = self.number()?;
                        match n {
                            Value::Int32(i) if !wide => Value::Int32(i),
                            Value::Int32(i) => Value::Int64(i as i64),
                            Value::Int64(i) if wide => Value::Int64(i),
                            other => {
                                return Err(format!(
                                    "JSON reader expected an integer or a string but found '{}'.",
                                    show_number(&other)
                                ));
                            }
                        }
                    }
                    _ => {
                        return Err(format!(
                            "JSON reader expected an integer or a string but found '{}'.",
                            self.found()?
                        ));
                    }
                }
            }
            "ISODate" => {
                if self.peek() == Some(')') {
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(0, |d| d.as_millis() as i64);
                    Value::Date(now)
                } else {
                    let s = self.expect_string()?;
                    Value::Date(
                        parse_iso(&s)
                            .ok_or_else(|| format!("Failed to parse string as a date: {s}"))?,
                    )
                }
            }
            _ => Value::ObjectId(object_id(&self.expect_string()?)?),
        };
        self.expect(')', "RIGHT_PAREN")?;
        Ok(v)
    }

    /// The whole text: a document, or the failure that says what it was
    /// instead.
    fn document(&mut self) -> Res<Doc> {
        let kind = match self.peek() {
            None => "END_OF_DOCUMENT",
            Some('{') => {
                self.at += 1;
                let save = self.at;
                if let Ok(Some(name)) = self.member_name()
                    && EXTENDED.contains(&name.as_str())
                {
                    let v = self.extended(&name)?;
                    return Err(not_a_document(match v {
                        Value::Int32(_) => "INT32",
                        Value::Int64(_) => "INT64",
                        Value::Double(_) => "DOUBLE",
                        Value::Date(_) => "DATE_TIME",
                        Value::ObjectId(_) => "OBJECT_ID",
                        _ => "UNDEFINED",
                    }));
                }
                self.at = save;
                return self.members();
            }
            Some('[') => "ARRAY",
            Some('"' | '\'') => {
                self.string()?;
                "STRING"
            }
            Some('-' | '0'..='9') => match self.number()? {
                Value::Int32(_) => "INT32",
                Value::Int64(_) => "INT64",
                _ => "DOUBLE",
            },
            Some(c) if Self::starts_word(c) => match self.word().as_str() {
                "NaN" | "Infinity" => "DOUBLE",
                "true" | "false" => "BOOLEAN",
                "null" => "NULL",
                "undefined" => "UNDEFINED",
                w => {
                    return Err(format!(
                        "JSON reader was expecting a value but found '{w}'."
                    ));
                }
            },
            _ => {
                return Err(format!(
                    "JSON reader was expecting a value but found '{}'.",
                    self.found()?
                ));
            }
        };
        Err(not_a_document(kind))
    }
}

/// Reads a document from JSON as `/give --metadata` does; text after the
/// document is ignored. The error is the official message.
pub fn parse(text: &str) -> Result<Doc, String> {
    Reader::new(text).document()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json(t: &str) -> String {
        parse(t).unwrap().to_json()
    }

    #[test]
    fn writes_the_relaxed_form() {
        assert_eq!(json(r#"{"Name":"x"}"#), r#"{"Name": "x"}"#);
        assert_eq!(json("{}"), "{}");
        assert_eq!(
            json(r#"{"n":{"$numberLong":"5"},"d":1.5,"l":[1,2,true,null],"x":{"y":"z"},"e":1e3}"#),
            r#"{"n": 5, "d": 1.5, "l": [1, 2, true, null], "x": {"y": "z"}, "e": 1000.0}"#
        );
        assert_eq!(json("{'a':'b'}"), r#"{"a": "b"}"#);
        assert_eq!(json("{a:1}"), r#"{"a": 1}"#);
        assert_eq!(json(r#"{"a":1} tail"#), r#"{"a": 1}"#);
        assert_eq!(json(r#"{"a":01}"#), r#"{"a": 1}"#);
        assert_eq!(json(r#"{"a":1,"a":2}"#), r#"{"a": 2}"#);
        assert_eq!(json(r#"{"a":1 "b":2}"#), r#"{"a": 1, "b": 2}"#);
        assert_eq!(json(r#"{"a":[,1]}"#), r#"{"a": [1]}"#);
    }

    #[test]
    fn writes_numbers_like_java() {
        assert_eq!(java_double(1.0), "1.0");
        assert_eq!(java_double(1.0e-7), "1.0E-7");
        assert_eq!(java_double(12345678.5), "1.23456785E7");
        assert_eq!(java_double(0.1), "0.1");
        assert_eq!(java_double(-0.0), "-0.0");
        assert_eq!(java_double(100.0), "100.0");
        assert_eq!(java_double(0.001), "0.001");
        assert_eq!(java_double(1.0e7), "1.0E7");
        assert_eq!(json(r#"{"a":NaN}"#), r#"{"a": {"$numberDouble": "NaN"}}"#);
        assert_eq!(
            json(r#"{"a":1E400}"#),
            r#"{"a": {"$numberDouble": "Infinity"}}"#
        );
        assert_eq!(json(r#"{"a":2147483648}"#), r#"{"a": 2147483648}"#);
    }

    #[test]
    fn dates_and_ids() {
        assert_eq!(
            json(r#"{"a":{"$date":0}}"#),
            r#"{"a": {"$date": "1970-01-01T00:00:00Z"}}"#
        );
        assert_eq!(
            json(r#"{"a":{"$date":1500}}"#),
            r#"{"a": {"$date": "1970-01-01T00:00:01.5Z"}}"#
        );
        assert_eq!(
            json(r#"{"a":{"$date":-1}}"#),
            r#"{"a": {"$date": {"$numberLong": "-1"}}}"#
        );
        assert_eq!(
            json(r#"{"a":{"$date":"2020-01-02T03:04:05.678Z"}}"#),
            r#"{"a": {"$date": "2020-01-02T03:04:05.678Z"}}"#
        );
        assert_eq!(
            json(r#"{"a":ISODate("2020-01-01T00:00:00Z"),"b":NumberLong(5)}"#),
            r#"{"a": {"$date": "2020-01-01T00:00:00Z"}, "b": 5}"#
        );
    }

    #[test]
    fn equality_ignores_order_not_kinds() {
        let a = parse(r#"{"b":1,"a":"s"}"#).unwrap();
        let b = parse(r#"{"a":"s", "b":1}"#).unwrap();
        assert_eq!(a, b);
        assert_ne!(parse(r#"{"a":1}"#).unwrap(), parse(r#"{"a":1.0}"#).unwrap());
        assert_ne!(
            parse(r#"{"a":1}"#).unwrap(),
            parse(r#"{"a":{"$numberLong":"1"}}"#).unwrap()
        );
        assert_ne!(parse("{}").unwrap(), parse(r#"{"a":1}"#).unwrap());
        assert_eq!(parse("{a:NaN}").unwrap(), parse("{a:NaN}").unwrap());
    }

    #[test]
    fn fails_with_the_official_messages() {
        let e = |t: &str| parse(t).unwrap_err();
        assert_eq!(
            e(r#"{"a":}"#),
            "JSON reader was expecting a value but found '}'."
        );
        assert_eq!(
            e(r#"{"a":1"#),
            "JSON reader was expecting a name but found '<eof>'."
        );
        assert_eq!(
            e("{bad"),
            "JSON reader was expecting ':' but found '<eof>'."
        );
        assert_eq!(
            e("[1,2]"),
            "readStartDocument can only be called when CurrentBSONType is DOCUMENT, not when CurrentBSONType is ARRAY."
        );
        assert_eq!(
            e(""),
            "readStartDocument can only be called when CurrentBSONType is DOCUMENT, not when CurrentBSONType is END_OF_DOCUMENT."
        );
        assert_eq!(
            e("null"),
            "readStartDocument can only be called when CurrentBSONType is DOCUMENT, not when CurrentBSONType is NULL."
        );
        assert_eq!(
            e(r#"{"a":+1}"#),
            "Invalid JSON input. Position: 6. Character: '+'."
        );
        assert_eq!(
            e(r#"{"a":.5}"#),
            "Invalid JSON input. Position: 6. Character: '.'."
        );
        assert_eq!(e(r#"{"a":1.}"#), "Invalid JSON number");
        assert_eq!(e(r#"{"a":0x10}"#), "Invalid JSON number");
        assert_eq!(
            e(r#"{"a":True}"#),
            "JSON reader was expecting a value but found 'True'."
        );
        assert_eq!(
            e(r#"{"a":[}"#),
            "JSON reader was expecting a value but found '}'."
        );
        assert_eq!(
            e(r#"{,"a":1}"#),
            "JSON reader was expecting a name but found ','."
        );
        assert_eq!(
            e(r#"{"a":1,,"b":2}"#),
            "JSON reader was expecting a name but found ','."
        );
        assert_eq!(
            e(r#"{"a":99999999999999999999}"#),
            "For input string: \"99999999999999999999\""
        );
        assert_eq!(
            e(r#"{"a":{"$numberLong":"x"}}"#),
            "Exception converting value 'x' to type java.lang.Long"
        );
        assert_eq!(
            e(r#"{"a":{"$oid":"zz"}}"#),
            "state should be: hexString has 24 characters"
        );
        assert_eq!(e(r#"{"a":"open"#), "End of file in JSON string.");
    }

    #[test]
    fn the_exact_form_reads_back() {
        let d = parse(
            r#"{"i":5,"l":{"$numberLong":"5"},"d":1.0,"n":NaN,"s":"é\n\u0001","t":{"$date":-5},"o":{"$oid":"507f1f77bcf86cd799439011"},"u":undefined,"a":[1,{"b":null}]}"#,
        )
        .unwrap();
        let back = parse(&d.to_exact()).unwrap();
        assert_eq!(d, back);
        assert_eq!(d.to_exact(), back.to_exact());
    }

    #[test]
    fn every_failure_of_the_spec() {
        let cases: &[(&str, &str)] = &[
            // Items and strings.
            (
                "{a.b:1}",
                "Invalid JSON input. Position: 3. Character: '.'.",
            ),
            (
                r"{'a':'x\q'}",
                "Invalid escape sequence in JSON string '\\q'.",
            ),
            (
                r"{'a':'x\u12zz'}",
                "For input string: \"12zz\" under radix 16",
            ),
            (r"{'a':'x\u12'", "Trying to read past EOF."),
            ("{a:'x", "End of file in JSON string."),
            // Numbers.
            ("{a:-}", "Invalid JSON number"),
            ("{a:-Inf}", "Invalid JSON number"),
            ("{a:-Infinityx}", "Invalid JSON number"),
            ("{a:1e+}", "Invalid JSON number"),
            ("{a:1d}", "Invalid JSON number"),
            ("{1:2}", "Invalid JSON number"),
            (
                "{a:9223372036854775808}",
                "For input string: \"9223372036854775808\"",
            ),
            // Values, names, colons.
            (
                "{a:foo}",
                "JSON reader was expecting a value but found 'foo'.",
            ),
            ("{a:)}", "JSON reader was expecting a value but found ')'."),
            ("{a:é}", "JSON reader was expecting a value but found 'é'."),
            (
                "{a:[1,,2]}",
                "JSON reader was expecting a value but found ','.",
            ),
            ("{a b:1}", "JSON reader was expecting ':' but found 'b'."),
            ("{a:1,b}", "JSON reader was expecting ':' but found '}'."),
            (
                "{a:{}",
                "JSON reader was expecting a name but found '<eof>'.",
            ),
            // The whole text.
            (
                "'s'",
                "readStartDocument can only be called when CurrentBSONType is DOCUMENT, not when CurrentBSONType is STRING.",
            ),
            (
                "5",
                "readStartDocument can only be called when CurrentBSONType is DOCUMENT, not when CurrentBSONType is INT32.",
            ),
            (
                "99999999999",
                "readStartDocument can only be called when CurrentBSONType is DOCUMENT, not when CurrentBSONType is INT64.",
            ),
            (
                "{$date:0}",
                "readStartDocument can only be called when CurrentBSONType is DOCUMENT, not when CurrentBSONType is DATE_TIME.",
            ),
            (
                "true",
                "readStartDocument can only be called when CurrentBSONType is DOCUMENT, not when CurrentBSONType is BOOLEAN.",
            ),
            ("foo", "JSON reader was expecting a value but found 'foo'."),
            // Extended forms.
            (
                "{a:{$numberInt:5}}",
                "JSON reader expected a string but found '5'.",
            ),
            (
                "{a:{$numberInt:'x'}}",
                "Exception converting value 'x' to type java.lang.Integer",
            ),
            (
                "{a:{$numberInt:'3000000000'}}",
                "Exception converting value '3000000000' to type java.lang.Integer",
            ),
            (
                "{a:{$numberDouble:'x'}}",
                "Exception converting value 'x' to type java.lang.Double",
            ),
            (
                "{a:{$numberLong:' 5'}}",
                "Exception converting value ' 5' to type java.lang.Long",
            ),
            (
                "{a:{$oid:'507f1f77bcf86cd79943901g'}}",
                "invalid hexadecimal character: [g]",
            ),
            (
                "{a:{$oid:'zz'}}",
                "state should be: hexString has 24 characters",
            ),
            (
                "{a:{$oid:'507f1f77bcf86cd799439011',x:1}}",
                "JSON reader expected token type 'END_OBJECT' but found ','.",
            ),
            (
                "{a:{$numberInt}}",
                "JSON reader expected token type 'COLON' but found '}'.",
            ),
            ("{a:{$date:'bad'}}", "Failed to parse string as a date"),
            (
                "{a:{$date:1.5}}",
                "JSON reader expected an integer or string but found '1.5'.",
            ),
            (
                "{a:{$date:{$numberLong:5}}}",
                "JSON reader expected a string but found '5'.",
            ),
            (
                "{a:{$undefined:false}}",
                "JSON reader requires $undefined to have the value of true but found 'false'.",
            ),
            // Shell forms.
            (
                "{a:NumberInt 5}",
                "JSON reader expected token type 'LEFT_PAREN' but found '5'.",
            ),
            (
                "{a:NumberInt(5}",
                "JSON reader expected token type 'RIGHT_PAREN' but found '}'.",
            ),
            ("{a:NumberInt('x')}", "For input string: \"x\""),
            (
                "{a:NumberInt(3000000000)}",
                "JSON reader expected an integer or a string but found '3000000000'.",
            ),
            (
                "{a:NumberInt(7.5)}",
                "JSON reader expected an integer or a string but found '7.5'.",
            ),
            (
                "{a:NumberLong()}",
                "JSON reader expected an integer or a string but found ')'.",
            ),
            (
                "{a:ISODate('bad')}",
                "Failed to parse string as a date: bad",
            ),
            (
                "{a:ISODate(5)}",
                "JSON reader expected a string but found '5'.",
            ),
            (
                "{a:ObjectId(5)}",
                "JSON reader expected a string but found '5'.",
            ),
        ];
        for (text, message) in cases {
            assert_eq!(parse(text).unwrap_err(), *message, "{text}");
        }
    }

    #[test]
    fn dates_and_java_number_texts_read() {
        let ok = |t: &str| parse(t).unwrap().to_json();
        assert_eq!(
            ok("{a:ISODate('2020-01-01')}"),
            r#"{"a": {"$date": "2020-01-01T00:00:00Z"}}"#
        );
        assert_eq!(
            ok("{a:ISODate('2020-01-01T00:00Z')}"),
            r#"{"a": {"$date": "2020-01-01T00:00:00Z"}}"#
        );
        assert_eq!(
            ok("{a:ISODate('2020-01-01T00:00:00-05:30')}"),
            r#"{"a": {"$date": "2020-01-01T05:30:00Z"}}"#
        );
        assert_eq!(
            ok("{a:ISODate('2020-01-01T00:00:00.1234Z')}"),
            r#"{"a": {"$date": "2020-01-01T00:00:00.123Z"}}"#
        );
        assert!(parse("{a:{$date:'2020-01-01T00:00:00+0200'}}").is_err());
        assert!(parse("{a:ISODate('2020-02-30T00:00:00Z')}").is_err());
        assert_eq!(ok("{a:{$numberDouble:' 1d'}}"), r#"{"a": 1.0}"#);
        assert_eq!(ok("{a:{$numberInt:'+5'}}"), r#"{"a": 5}"#);
        assert_eq!(ok("{a:NumberLong(5000000000)}"), r#"{"a": 5000000000}"#);
        assert_eq!(
            ok("{a:{$oid:'507F1F77BCF86CD799439011'}}"),
            r#"{"a": {"$oid": "507f1f77bcf86cd799439011"}}"#
        );
        assert_eq!(ok("{a:-0.0}"), r#"{"a": -0.0}"#);
        assert_eq!(
            ok("{a:-Infinity}"),
            r#"{"a": {"$numberDouble": "-Infinity"}}"#
        );
        assert_eq!(ok("{ }"), "{}");
        assert_eq!(ok("{a:1}}"), r#"{"a": 1}"#);
        assert_eq!(ok("{a:[,]}"), r#"{"a": []}"#);
    }
}
