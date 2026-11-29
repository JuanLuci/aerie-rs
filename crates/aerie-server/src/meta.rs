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

/// The milliseconds of an ISO date-time with an offset (`Z` or `+hh:mm`).
fn parse_iso(t: &str) -> Option<i64> {
    let b = t.as_bytes();
    let num = |a: usize, n: usize| -> Option<i64> { t.get(a..a + n)?.parse().ok() };
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':' {
        return None;
    }
    let (y, mo, d) = (num(0, 4)?, num(5, 2)?, num(8, 2)?);
    let (h, mi, s) = (num(11, 2)?, num(14, 2)?, num(17, 2)?);
    let mut i = 19;
    let mut milli = 0;
    if b.get(i) == Some(&b'.') {
        let end = (i + 1..b.len()).find(|&k| !b[k].is_ascii_digit())?;
        let f = &t[i + 1..end];
        let f = format!("{f:0<3}");
        milli = f[..3].parse().ok()?;
        i = end;
    }
    let off = match &t[i..] {
        "Z" => 0,
        o if o.len() == 6 && (o.starts_with('+') || o.starts_with('-')) => {
            let v = o[1..3].parse::<i64>().ok()? * 3600 + o[4..6].parse::<i64>().ok()? * 60;
            if o.starts_with('-') { -v } else { v }
        }
        _ => return None,
    };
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
// Reader

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    BeginObj,
    EndObj,
    BeginArr,
    EndArr,
    LParen,
    RParen,
    Colon,
    Comma,
    Str(String),
    Word(String),
    Int32(i32),
    Int64(i64),
    Double(f64),
    Eof,
}

impl Tok {
    /// How the official messages show a token.
    fn shown(&self) -> String {
        match self {
            Tok::BeginObj => "{".into(),
            Tok::EndObj => "}".into(),
            Tok::BeginArr => "[".into(),
            Tok::EndArr => "]".into(),
            Tok::LParen => "(".into(),
            Tok::RParen => ")".into(),
            Tok::Colon => ":".into(),
            Tok::Comma => ",".into(),
            Tok::Str(s) | Tok::Word(s) => s.clone(),
            Tok::Int32(i) => i.to_string(),
            Tok::Int64(i) => i.to_string(),
            Tok::Double(d) => java_double(*d),
            Tok::Eof => "<eof>".into(),
        }
    }
}

type Res<T> = Result<T, String>;

struct Reader {
    s: Vec<u16>,
    pos: usize,
    peeked: Vec<Tok>,
}

fn is_white(u: u16) -> bool {
    matches!(u, 9..=13 | 0x1c..=0x20 | 0x1680 | 0x2000..=0x2006 | 0x2008..=0x200a | 0x2028 | 0x2029 | 0x205f | 0x3000)
}

fn unit_char(u: u16) -> Option<char> {
    char::from_u32(u as u32)
}

impl Reader {
    fn new(text: &str) -> Self {
        Self {
            s: text.encode_utf16().collect(),
            pos: 0,
            peeked: Vec::new(),
        }
    }

    fn read(&mut self) -> Option<u16> {
        let c = self.s.get(self.pos).copied();
        self.pos += 1;
        c
    }

    /// Takes back the last unit read (the end of the text counts as one).
    fn unread(&mut self) {
        self.pos -= 1;
    }

    fn next(&mut self) -> Res<Tok> {
        if let Some(t) = self.peeked.pop() {
            return Ok(t);
        }
        self.scan()
    }

    fn push_back(&mut self, t: Tok) {
        self.peeked.push(t);
    }

    fn scan(&mut self) -> Res<Tok> {
        let mut c = self.read();
        while c.is_some_and(is_white) {
            c = self.read();
        }
        let Some(c) = c else {
            self.pos = self.s.len();
            return Ok(Tok::Eof);
        };
        let ch = unit_char(c).unwrap_or('\u{fffd}');
        match ch {
            '{' => Ok(Tok::BeginObj),
            '}' => Ok(Tok::EndObj),
            '[' => Ok(Tok::BeginArr),
            ']' => Ok(Tok::EndArr),
            '(' => Ok(Tok::LParen),
            ')' => Ok(Tok::RParen),
            ':' => Ok(Tok::Colon),
            ',' => Ok(Tok::Comma),
            '\'' | '"' => self.scan_string(c),
            '-' | '0'..='9' => self.scan_number(ch),
            '$' | '_' => Ok(self.scan_word(ch)),
            c if c.is_alphabetic() => Ok(self.scan_word(c)),
            _ => Err(format!(
                "Invalid JSON input. Position: {}. Character: '{ch}'.",
                self.pos
            )),
        }
    }

    fn scan_word(&mut self, first: char) -> Tok {
        let mut w = String::from(first);
        loop {
            match self.read().and_then(unit_char) {
                Some(c) if c == '$' || c == '_' || c.is_alphanumeric() => w.push(c),
                _ => {
                    self.unread();
                    return Tok::Word(w);
                }
            }
        }
    }

    fn scan_string(&mut self, quote: u16) -> Res<Tok> {
        let mut out: Vec<u16> = Vec::new();
        loop {
            let Some(c) = self.read() else {
                self.pos = self.s.len();
                return Err("End of file in JSON string.".into());
            };
            if c == quote {
                return Ok(Tok::Str(String::from_utf16_lossy(&out)));
            }
            if c != 0x5c {
                out.push(c);
                continue;
            }
            let Some(e) = self.read() else {
                self.pos = self.s.len();
                return Err("End of file in JSON string.".into());
            };
            match unit_char(e).unwrap_or('\u{fffd}') {
                '\'' => out.push(0x27),
                '"' => out.push(0x22),
                '\\' => out.push(0x5c),
                '/' => out.push(0x2f),
                'b' => out.push(8),
                'f' => out.push(12),
                'n' => out.push(10),
                'r' => out.push(13),
                't' => out.push(9),
                'u' => {
                    let mut v: u32 = 0;
                    for _ in 0..4 {
                        let Some(h) = self.read() else {
                            self.pos = self.s.len();
                            return Err("End of file in JSON string.".into());
                        };
                        match unit_char(h).and_then(|c| c.to_digit(16)) {
                            Some(d) => v = v * 16 + d,
                            None => {
                                return Err(format!(
                                    "Invalid escape sequence in JSON string '\\u{}'.",
                                    unit_char(h).unwrap_or('\u{fffd}')
                                ));
                            }
                        }
                    }
                    out.push(v as u16);
                }
                other => {
                    return Err(format!(
                        "Invalid escape sequence in JSON string '\\{other}'."
                    ));
                }
            }
        }
    }

    fn scan_number(&mut self, first: char) -> Res<Tok> {
        #[derive(Clone, Copy, PartialEq)]
        enum St {
            Minus,
            Zero,
            Digits,
            Point,
            Frac,
            ExpLetter,
            ExpSign,
            ExpDigits,
            MinusI,
        }
        let mut lex = String::from(first);
        let mut st = match first {
            '-' => St::Minus,
            '0' => St::Zero,
            _ => St::Digits,
        };
        let mut double = false;
        loop {
            let c = self.read().and_then(unit_char);
            let end = |c: Option<char>| match c {
                None => true,
                Some(c) => matches!(c, ',' | '}' | ']' | ')') || c.is_whitespace(),
            };
            let digit = c.is_some_and(|c| c.is_ascii_digit());
            let mut done = false;
            let mut bad = false;
            match st {
                St::Minus => match c {
                    Some('0') => st = St::Zero,
                    Some('I') => st = St::MinusI,
                    _ if digit => st = St::Digits,
                    _ => bad = true,
                },
                St::Zero | St::Digits => match c {
                    Some('.') => st = St::Point,
                    Some('e' | 'E') => st = St::ExpLetter,
                    _ if end(c) => done = true,
                    _ if digit => st = St::Digits,
                    _ => bad = true,
                },
                St::Point => {
                    double = true;
                    if digit {
                        st = St::Frac;
                    } else {
                        bad = true;
                    }
                }
                St::Frac => match c {
                    Some('e' | 'E') => st = St::ExpLetter,
                    _ if end(c) => done = true,
                    _ if digit => {}
                    _ => bad = true,
                },
                St::ExpLetter => {
                    double = true;
                    match c {
                        Some('+' | '-') => st = St::ExpSign,
                        _ if digit => st = St::ExpDigits,
                        _ => bad = true,
                    }
                }
                St::ExpSign => {
                    if digit {
                        st = St::ExpDigits;
                    } else {
                        bad = true;
                    }
                }
                St::ExpDigits => match c {
                    _ if end(c) => done = true,
                    _ if digit => {}
                    _ => bad = true,
                },
                St::MinusI => {
                    // The rest of "-Infinity", `c` being its second letter.
                    let mut cur = c;
                    let mut ok = true;
                    for want in "nfinity".chars() {
                        if cur != Some(want) {
                            ok = false;
                            break;
                        }
                        cur = self.read().and_then(unit_char);
                    }
                    if ok && end(cur) {
                        self.unread();
                        return Ok(Tok::Double(f64::NEG_INFINITY));
                    }
                    bad = true;
                }
            }
            if bad {
                return Err("Invalid JSON number".into());
            }
            if done {
                self.unread();
                return if double {
                    Ok(Tok::Double(lex.parse().unwrap_or(f64::NAN)))
                } else {
                    let v: i64 = lex
                        .parse()
                        .map_err(|_| format!("For input string: \"{lex}\""))?;
                    Ok(match i32::try_from(v) {
                        Ok(i) => Tok::Int32(i),
                        Err(_) => Tok::Int64(v),
                    })
                };
            }
            if let Some(c) = c {
                lex.push(c);
            }
        }
    }

    // ---- the document reader

    fn expecting_value(t: &Tok) -> String {
        format!(
            "JSON reader was expecting a value but found '{}'.",
            t.shown()
        )
    }

    fn document(&mut self) -> Res<Doc> {
        let mut d = Doc::default();
        let mut first = true;
        loop {
            let mut t = self.next()?;
            if !first && t == Tok::Comma {
                t = self.next()?;
            }
            first = false;
            let name = match t {
                Tok::Str(s) | Tok::Word(s) => s,
                Tok::EndObj => return Ok(d),
                t => {
                    return Err(format!(
                        "JSON reader was expecting a name but found '{}'.",
                        t.shown()
                    ));
                }
            };
            let c = self.next()?;
            if c != Tok::Colon {
                return Err(format!(
                    "JSON reader was expecting ':' but found '{}'.",
                    c.shown()
                ));
            }
            let v = self.value()?;
            d.insert(name, v);
        }
    }

    fn array(&mut self) -> Res<Vec<Value>> {
        let mut a = Vec::new();
        loop {
            let mut t = self.next()?;
            if t == Tok::Comma {
                t = self.next()?;
            }
            if t == Tok::EndArr {
                return Ok(a);
            }
            self.push_back(t);
            a.push(self.value()?);
        }
    }

    fn value(&mut self) -> Res<Value> {
        let t = self.next()?;
        self.value_of(t)
    }

    fn value_of(&mut self, t: Tok) -> Res<Value> {
        match t {
            Tok::Str(s) => Ok(Value::Str(s)),
            Tok::Int32(i) => Ok(Value::Int32(i)),
            Tok::Int64(i) => Ok(Value::Int64(i)),
            Tok::Double(d) => Ok(Value::Double(d)),
            Tok::BeginArr => Ok(Value::Array(self.array()?)),
            Tok::BeginObj => self.object_value(),
            Tok::Word(w) => match w.as_str() {
                "NaN" => Ok(Value::Double(f64::NAN)),
                "Infinity" => Ok(Value::Double(f64::INFINITY)),
                "true" => Ok(Value::Bool(true)),
                "false" => Ok(Value::Bool(false)),
                "null" => Ok(Value::Null),
                "undefined" => Ok(Value::Undefined),
                "NumberInt" | "NumberLong" | "ISODate" | "ObjectId" => self.function(&w),
                _ => Err(Self::expecting_value(&Tok::Word(w))),
            },
            t => Err(Self::expecting_value(&t)),
        }
    }

    /// `NumberInt(5)`, `NumberLong("5")`, `ISODate("…")`, `ObjectId("…")`.
    fn function(&mut self, name: &str) -> Res<Value> {
        let open = self.next()?;
        if open != Tok::LParen {
            return Err(format!(
                "JSON reader expected '(' but found '{}'.",
                open.shown()
            ));
        }
        let arg = self.next()?;
        let close = self.next()?;
        if close != Tok::RParen {
            return Err(format!(
                "JSON reader expected ')' but found '{}'.",
                close.shown()
            ));
        }
        let text = |t: &Tok| t.shown();
        match name {
            "NumberInt" => text(&arg)
                .trim()
                .parse::<i32>()
                .map(Value::Int32)
                .map_err(|_| format!("For input string: \"{}\"", text(&arg))),
            "NumberLong" => text(&arg)
                .trim()
                .parse::<i64>()
                .map(Value::Int64)
                .map_err(|_| format!("For input string: \"{}\"", text(&arg))),
            "ISODate" => parse_iso(&text(&arg))
                .map(Value::Date)
                .ok_or_else(|| format!("Invalid date format: {}", text(&arg))),
            _ => object_id(&text(&arg)).map(Value::ObjectId),
        }
    }

    /// After a `{` in a value: a number, date or object id in its extended
    /// form, or an ordinary document.
    fn object_value(&mut self) -> Res<Value> {
        let first = self.next()?;
        let key = match &first {
            Tok::Str(k) | Tok::Word(k) if k.starts_with('$') => k.clone(),
            _ => {
                self.push_back(first);
                return Ok(Value::Doc(self.document()?));
            }
        };
        if !matches!(
            key.as_str(),
            "$oid" | "$date" | "$numberInt" | "$numberLong" | "$numberDouble" | "$undefined"
        ) {
            self.push_back(first);
            return Ok(Value::Doc(self.document()?));
        }
        let colon = self.next()?;
        if colon != Tok::Colon {
            return Err(format!(
                "JSON reader was expecting ':' but found '{}'.",
                colon.shown()
            ));
        }
        let v = match key.as_str() {
            "$oid" => match self.next()? {
                Tok::Str(s) => Value::ObjectId(object_id(&s)?),
                t => return Err(Self::expecting_value(&t)),
            },
            "$numberInt" => match self.next()? {
                Tok::Str(s) => Value::Int32(s.parse().map_err(|_| {
                    format!("Exception converting value '{s}' to type java.lang.Integer")
                })?),
                t => return Err(Self::expecting_value(&t)),
            },
            "$numberLong" => match self.next()? {
                Tok::Str(s) => Value::Int64(s.parse().map_err(|_| {
                    format!("Exception converting value '{s}' to type java.lang.Long")
                })?),
                t => return Err(Self::expecting_value(&t)),
            },
            "$numberDouble" => match self.next()? {
                Tok::Str(s) => Value::Double(match s.as_str() {
                    "NaN" => f64::NAN,
                    "Infinity" => f64::INFINITY,
                    "-Infinity" => f64::NEG_INFINITY,
                    s => s.parse().map_err(|_| {
                        format!("Exception converting value '{s}' to type java.lang.Double")
                    })?,
                }),
                t => return Err(Self::expecting_value(&t)),
            },
            "$undefined" => match self.next()? {
                Tok::Word(w) if w == "true" => Value::Undefined,
                t => return Err(Self::expecting_value(&t)),
            },
            _ => match self.next()? {
                Tok::Int32(i) => Value::Date(i as i64),
                Tok::Int64(i) => Value::Date(i),
                Tok::Str(s) => {
                    Value::Date(parse_iso(&s).ok_or_else(|| format!("Invalid date format: {s}"))?)
                }
                Tok::BeginObj => {
                    // `{"$numberLong": "…"}`.
                    let k = self.next()?;
                    let c = self.next()?;
                    let v = self.next()?;
                    let e = self.next()?;
                    match (k, c, v, e) {
                        (Tok::Str(k), Tok::Colon, Tok::Str(s), Tok::EndObj)
                            if k == "$numberLong" =>
                        {
                            Value::Date(s.parse().map_err(|_| {
                                format!("Exception converting value '{s}' to type java.lang.Long")
                            })?)
                        }
                        (_, _, v, _) => return Err(Self::expecting_value(&v)),
                    }
                }
                t => return Err(Self::expecting_value(&t)),
            },
        };
        let end = self.next()?;
        if end != Tok::EndObj {
            return Err(format!(
                "JSON reader expected '}}' but found '{}'.",
                end.shown()
            ));
        }
        Ok(v)
    }
}

fn object_id(s: &str) -> Res<[u8; 12]> {
    if s.len() != 24 {
        return Err("state should be: hexString has 24 characters".into());
    }
    let mut b = [0u8; 12];
    for (i, o) in b.iter_mut().enumerate() {
        *o = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16)
            .map_err(|_| format!("Invalid hex string '{s}'"))?;
    }
    Ok(b)
}

/// The kind a first token announces (for the message that tells a document
/// was wanted).
fn kind_name(t: &Tok) -> &'static str {
    match t {
        Tok::Str(_) => "STRING",
        Tok::Int32(_) => "INT32",
        Tok::Int64(_) => "INT64",
        Tok::Double(_) => "DOUBLE",
        Tok::BeginArr => "ARRAY",
        Tok::Eof => "END_OF_DOCUMENT",
        _ => "DOCUMENT",
    }
}

/// Reads a document from JSON as `/give --metadata` does; text after the
/// document is ignored. The error is the official message.
pub fn parse(text: &str) -> Result<Doc, String> {
    let mut r = Reader::new(text);
    let t = r.next()?;
    match t {
        Tok::BeginObj => {
            let first = r.next()?;
            let ext = matches!(&first, Tok::Str(k) | Tok::Word(k)
                if matches!(k.as_str(), "$oid" | "$date" | "$numberInt" | "$numberLong" | "$numberDouble" | "$undefined"));
            r.push_back(first.clone());
            if ext {
                let kind = match &first {
                    Tok::Str(k) | Tok::Word(k) => match k.as_str() {
                        "$oid" => "OBJECT_ID",
                        "$date" => "DATE_TIME",
                        "$numberInt" => "INT32",
                        "$numberLong" => "INT64",
                        "$numberDouble" => "DOUBLE",
                        _ => "UNDEFINED",
                    },
                    _ => "DOCUMENT",
                };
                // The value is read first, as the official reader does.
                r.push_back(Tok::BeginObj);
                let _ = r.value()?;
                return Err(not_a_document(kind));
            }
            r.document()
        }
        Tok::Word(w) => {
            let kind = match w.as_str() {
                "NaN" | "Infinity" => "DOUBLE",
                "true" | "false" => "BOOLEAN",
                "null" => "NULL",
                "undefined" => "UNDEFINED",
                _ => return Err(Reader::expecting_value(&Tok::Word(w))),
            };
            Err(not_a_document(kind))
        }
        Tok::EndObj | Tok::EndArr | Tok::LParen | Tok::RParen | Tok::Colon | Tok::Comma => {
            Err(Reader::expecting_value(&t))
        }
        t => Err(not_a_document(kind_name(&t))),
    }
}

fn not_a_document(kind: &str) -> String {
    format!(
        "readStartDocument can only be called when CurrentBSONType is DOCUMENT, not when CurrentBSONType is {kind}."
    )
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
}
