//! The expression language of NPC role files (spec 41): what a `Compute`
//! value or a parameter's `Value` string is worked out with. Numbers are
//! doubles; there are booleans, strings and arrays of each; operators work
//! only on the types the official server allows (arithmetic and comparison
//! on numbers, `==`/`!=` also on booleans, `&&`/`||`/`!` on booleans,
//! bitwise operators on numbers cast to int). Both sides of `&&` and `||` are
//! evaluated. Functions: `max`, `min`, `isEmpty`, `isEmptyStringArray`,
//! `isEmptyNumberArray`, `random`, `randomInRange`, `makeRange`.

use std::collections::HashMap;

/// A value.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Num(f64),
    Bool(bool),
    /// A string; `None` is a missing (null) string.
    Str(Option<String>),
    Nums(Vec<f64>),
    Strs(Vec<String>),
    Bools(Vec<bool>),
    /// `[]`: an array of any type.
    Empty,
}

impl Value {
    pub fn kind(&self) -> Kind {
        match self {
            Value::Num(_) => Kind::Num,
            Value::Bool(_) => Kind::Bool,
            Value::Str(_) => Kind::Str,
            Value::Nums(_) => Kind::Nums,
            Value::Strs(_) => Kind::Strs,
            Value::Bools(_) => Kind::Bools,
            Value::Empty => Kind::Empty,
        }
    }

    /// The value as JSON (arrays as arrays, null strings as null).
    pub fn to_json(&self) -> serde_json::Value {
        use serde_json::json;
        match self {
            Value::Num(n) => json!(n),
            Value::Bool(b) => json!(b),
            Value::Str(s) => json!(s),
            Value::Nums(v) => json!(v),
            Value::Strs(v) => json!(v),
            Value::Bools(v) => json!(v),
            Value::Empty => json!([]),
        }
    }

    /// A JSON literal as a value (arrays must hold one type).
    pub fn from_json(v: &serde_json::Value) -> Option<Value> {
        use serde_json::Value as J;
        Some(match v {
            J::Number(n) => Value::Num(n.as_f64()?),
            J::Bool(b) => Value::Bool(*b),
            J::String(s) => Value::Str(Some(s.clone())),
            J::Null => Value::Str(None),
            J::Array(a) if a.is_empty() => Value::Empty,
            J::Array(a) => match &a[0] {
                J::Number(_) => Value::Nums(a.iter().map(|x| x.as_f64()).collect::<Option<_>>()?),
                J::String(_) => Value::Strs(
                    a.iter()
                        .map(|x| x.as_str().map(str::to_owned))
                        .collect::<Option<_>>()?,
                ),
                J::Bool(_) => Value::Bools(a.iter().map(|x| x.as_bool()).collect::<Option<_>>()?),
                _ => return None,
            },
            J::Object(_) => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Num,
    Bool,
    Str,
    Nums,
    Strs,
    Bools,
    Empty,
}

impl Kind {
    /// Whether a value of this kind can stand where `to` is wanted.
    pub fn assignable(self, to: Kind) -> bool {
        self == to || self == Kind::Empty && matches!(to, Kind::Nums | Kind::Strs | Kind::Bools)
    }
}

/// Random numbers for `random` and `randomInRange`.
pub trait Random {
    /// Uniform in [0, 1).
    fn next(&mut self) -> f64;
}

/// Names an expression can read.
pub type Scope = HashMap<String, Value>;

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Num(f64),
    Str(String),
    Ident(String),
    Op(&'static str),
}

const OPS: [&str; 26] = [
    "**", ">=", "<=", "!=", "==", "&&", "||", "(", ")", "[", "]", ",", "!", "~", "%", "/", "*",
    "-", "+", ">", "<", "&", "^", "|", "?", ":",
];

fn lex(s: &str) -> Result<Vec<Tok>, String> {
    let c: Vec<char> = s.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < c.len() {
        let ch = c[i];
        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        if ch.is_alphabetic() || ch == '_' {
            let st = i;
            i += 1;
            while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_') {
                i += 1;
            }
            out.push(Tok::Ident(c[st..i].iter().collect()));
            continue;
        }
        if ch.is_ascii_digit() || ch == '.' && c.get(i + 1).is_some_and(|d| d.is_ascii_digit()) {
            let st = i;
            while i < c.len() && c[i].is_ascii_digit() {
                i += 1;
            }
            if i < c.len() && c[i] == '.' {
                i += 1;
                if !c.get(i).is_some_and(|d| d.is_ascii_digit()) {
                    return Err("Invalid number format".into());
                }
                while i < c.len() && c[i].is_ascii_digit() {
                    i += 1;
                }
            }
            if i < c.len() && (c[i] == 'e' || c[i] == 'E') {
                i += 1;
                if i < c.len() && (c[i] == '-' || c[i] == '+') {
                    i += 1;
                }
                if !c.get(i).is_some_and(|d| d.is_ascii_digit()) {
                    return Err("Invalid number format".into());
                }
                while i < c.len() && c[i].is_ascii_digit() {
                    i += 1;
                }
            }
            let t: String = c[st..i].iter().collect();
            out.push(Tok::Num(t.parse().map_err(|_| "Invalid number format")?));
            continue;
        }
        if ch == '"' || ch == '\'' {
            let mut t = String::new();
            i += 1;
            loop {
                let Some(&x) = c.get(i) else {
                    return Err("Unterminated string".into());
                };
                if x == ch {
                    i += 1;
                    break;
                }
                if x == '\\' {
                    i += 1;
                    t.push(*c.get(i).ok_or("Unterminated string")?);
                } else {
                    t.push(x);
                }
                i += 1;
            }
            out.push(Tok::Str(t));
            continue;
        }
        // Longest operator match.
        let op = OPS
            .iter()
            .filter(|o| o.len() <= 2 && *o != &"?" && *o != &":")
            .filter(|o| {
                let oc: Vec<char> = o.chars().collect();
                c[i..].starts_with(&oc)
            })
            .max_by_key(|o| o.len())
            .ok_or_else(|| format!("Invalid character in expression :{ch}"))?;
        i += op.len();
        out.push(Tok::Op(op));
    }
    Ok(out)
}

/// A parsed expression.
#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    Lit(Value),
    Name(String),
    Unary(&'static str, Box<Expr>),
    Binary(&'static str, Box<Expr>, Box<Expr>),
    Call(String, Vec<Expr>),
    Array(Vec<Expr>),
}

fn precedence(op: &str) -> Option<(u8, bool)> {
    // (precedence, right to left)
    Some(match op {
        "**" => (15, true),
        "%" | "/" | "*" => (14, false),
        "-" | "+" => (13, false),
        ">=" | ">" | "<=" | "<" => (11, false),
        "!=" | "==" => (10, false),
        "&" => (9, false),
        "^" => (8, false),
        "|" => (7, false),
        "&&" => (6, false),
        "||" => (5, false),
        _ => return None,
    })
}

struct Parser {
    t: Vec<Tok>,
    p: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.t.get(self.p)
    }

    fn eat(&mut self, op: &str) -> bool {
        if self.peek() == Some(&Tok::Op(leak(op))) {
            self.p += 1;
            true
        } else {
            false
        }
    }

    fn expr(&mut self, min: u8) -> Result<Expr, String> {
        let mut lhs = self.unary()?;
        while let Some(Tok::Op(op)) = self.peek().cloned() {
            let Some((prec, rtl)) = precedence(op) else {
                break;
            };
            if prec < min {
                break;
            }
            self.p += 1;
            let next = if rtl { prec } else { prec + 1 };
            let rhs = self.expr(next)?;
            lhs = Expr::Binary(op, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn unary(&mut self) -> Result<Expr, String> {
        for op in ["-", "+", "!", "~"] {
            if self.eat(op) {
                // Unary operators (16) bind tighter than every binary one.
                let e = self.unary()?;
                return Ok(Expr::Unary(leak(op), Box::new(e)));
            }
        }
        self.atom()
    }

    fn list(&mut self, close: &str) -> Result<Vec<Expr>, String> {
        let mut args = Vec::new();
        if self.eat(close) {
            return Ok(args);
        }
        loop {
            args.push(self.expr(0)?);
            if self.eat(close) {
                return Ok(args);
            }
            if !self.eat(",") {
                return Err("Missing closing bracket".into());
            }
        }
    }

    fn atom(&mut self) -> Result<Expr, String> {
        let t = self.peek().cloned().ok_or("Not enough operands")?;
        self.p += 1;
        match t {
            Tok::Num(n) => Ok(Expr::Lit(Value::Num(n))),
            Tok::Str(s) => Ok(Expr::Lit(Value::Str(Some(s)))),
            Tok::Ident(n) => {
                if self.eat("(") {
                    Ok(Expr::Call(n, self.list(")")?))
                } else {
                    Ok(Expr::Name(n))
                }
            }
            Tok::Op("(") => {
                let e = self.expr(0)?;
                if !self.eat(")") {
                    return Err("Missing closing bracket".into());
                }
                Ok(e)
            }
            Tok::Op("[") => Ok(Expr::Array(self.list("]")?)),
            Tok::Op(o) => Err(format!("Expected unary operator: {o}")),
        }
    }
}

fn leak(s: &str) -> &'static str {
    OPS.iter().find(|o| **o == s).copied().unwrap_or("?")
}

/// Parses an expression.
pub fn parse(s: &str) -> Result<Expr, String> {
    let mut p = Parser { t: lex(s)?, p: 0 };
    let e = p.expr(0)?;
    if p.p != p.t.len() {
        return Err("Too many operands".into());
    }
    Ok(e)
}

const PI: f64 = std::f64::consts::PI as f32 as f64;

impl Expr {
    /// Whether it calls a function whose value changes per evaluation.
    pub fn is_variant(&self) -> bool {
        match self {
            Expr::Call(n, a) => {
                n == "random" || n == "randomInRange" || a.iter().any(Expr::is_variant)
            }
            Expr::Unary(_, e) => e.is_variant(),
            Expr::Binary(_, a, b) => a.is_variant() || b.is_variant(),
            Expr::Array(a) => a.iter().any(Expr::is_variant),
            _ => false,
        }
    }

    /// The names it reads (scope variables, not constants or functions).
    pub fn names(&self, out: &mut Vec<String>) {
        match self {
            Expr::Name(n) => {
                if !matches!(n.as_str(), "true" | "false" | "PI") && !out.contains(n) {
                    out.push(n.clone());
                }
            }
            Expr::Unary(_, e) => e.names(out),
            Expr::Binary(_, a, b) => {
                a.names(out);
                b.names(out);
            }
            Expr::Call(_, a) | Expr::Array(a) => a.iter().for_each(|e| e.names(out)),
            Expr::Lit(_) => {}
        }
    }

    /// Works it out.
    pub fn eval(&self, scope: &Scope, rnd: &mut dyn Random) -> Result<Value, String> {
        use Value::*;
        Ok(match self {
            Expr::Lit(v) => v.clone(),
            Expr::Name(n) => match n.as_str() {
                "true" => Bool(true),
                "false" => Bool(false),
                "PI" => Num(PI),
                _ => scope
                    .get(n)
                    .cloned()
                    .ok_or_else(|| format!("Unknown identifier '{n}'"))?,
            },
            Expr::Unary(op, e) => match (*op, e.eval(scope, rnd)?) {
                ("+", Num(n)) => Num(n),
                ("-", Num(n)) => Num(-n),
                ("!", Bool(b)) => Bool(!b),
                ("~", Num(n)) => Num(!(n as i32) as f64),
                (op, v) => return Err(format!("No operator {op} for {:?}", v.kind())),
            },
            Expr::Binary(op, a, b) => {
                let (a, b) = (a.eval(scope, rnd)?, b.eval(scope, rnd)?);
                match (*op, a, b) {
                    ("**", Num(x), Num(y)) => Num(x.powf(y)),
                    ("%", Num(x), Num(y)) => Num(x % y),
                    ("/", Num(x), Num(y)) => Num(x / y),
                    ("*", Num(x), Num(y)) => Num(x * y),
                    ("-", Num(x), Num(y)) => Num(x - y),
                    ("+", Num(x), Num(y)) => Num(x + y),
                    (">=", Num(x), Num(y)) => Bool(x >= y),
                    (">", Num(x), Num(y)) => Bool(x > y),
                    ("<=", Num(x), Num(y)) => Bool(x <= y),
                    ("<", Num(x), Num(y)) => Bool(x < y),
                    ("!=", Num(x), Num(y)) => Bool(x != y),
                    ("==", Num(x), Num(y)) => Bool(x == y),
                    ("!=", Bool(x), Bool(y)) => Bool(x != y),
                    ("==", Bool(x), Bool(y)) => Bool(x == y),
                    ("&", Num(x), Num(y)) => Num(((x as i32) & (y as i32)) as f64),
                    ("^", Num(x), Num(y)) => Num(((x as i32) ^ (y as i32)) as f64),
                    ("|", Num(x), Num(y)) => Num(((x as i32) | (y as i32)) as f64),
                    ("&&", Bool(x), Bool(y)) => Bool(x && y),
                    ("||", Bool(x), Bool(y)) => Bool(x || y),
                    (op, x, y) => {
                        return Err(format!(
                            "No operator {op} for {:?}, {:?}",
                            x.kind(),
                            y.kind()
                        ));
                    }
                }
            }
            Expr::Call(n, args) => {
                let a: Vec<Value> = args
                    .iter()
                    .map(|e| e.eval(scope, rnd))
                    .collect::<Result<_, _>>()?;
                match (n.as_str(), a.as_slice()) {
                    ("max", [Num(x), Num(y)]) => Num(x.max(*y)),
                    ("min", [Num(x), Num(y)]) => Num(x.min(*y)),
                    ("isEmpty", [Str(s)]) => Bool(s.as_deref().is_none_or(str::is_empty)),
                    ("isEmptyStringArray", [Strs(v)]) => Bool(v.is_empty()),
                    ("isEmptyStringArray", [Empty]) => Bool(true),
                    ("isEmptyNumberArray", [Nums(v)]) => Bool(v.is_empty()),
                    ("isEmptyNumberArray", [Empty]) => Bool(true),
                    ("random", []) => Num(rnd.next()),
                    // nextDouble(origin, bound): origin + r × (bound − origin).
                    ("randomInRange", [Num(lo), Num(hi)]) => Num(lo + rnd.next() * (hi - lo)),
                    ("makeRange", [Num(v)]) => Nums(vec![*v, *v]),
                    _ => return Err(format!("Unknown function {n} with {} arguments", a.len())),
                }
            }
            Expr::Array(items) => {
                let v: Vec<Value> = items
                    .iter()
                    .map(|e| e.eval(scope, rnd))
                    .collect::<Result<_, _>>()?;
                match v.first() {
                    None => Empty,
                    Some(Num(_)) => Nums(
                        v.into_iter()
                            .map(|x| {
                                if let Num(n) = x {
                                    Ok(n)
                                } else {
                                    Err("Mismatching types in array".to_string())
                                }
                            })
                            .collect::<Result<_, _>>()?,
                    ),
                    Some(Bool(_)) => Bools(
                        v.into_iter()
                            .map(|x| {
                                if let Bool(n) = x {
                                    Ok(n)
                                } else {
                                    Err("Mismatching types in array".to_string())
                                }
                            })
                            .collect::<Result<_, _>>()?,
                    ),
                    Some(Str(_)) => Strs(
                        v.into_iter()
                            .map(|x| {
                                if let Str(Some(n)) = x {
                                    Ok(n)
                                } else {
                                    Err("Mismatching types in array".to_string())
                                }
                            })
                            .collect::<Result<_, _>>()?,
                    ),
                    Some(other) => {
                        return Err(format!("Invalid type in array: {:?}", other.kind()));
                    }
                }
            }
        })
    }
}

/// Parses and works out an expression.
pub fn eval(s: &str, scope: &Scope, rnd: &mut dyn Random) -> Result<Value, String> {
    parse(s)?.eval(scope, rnd)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Half;
    impl Random for Half {
        fn next(&mut self) -> f64 {
            0.5
        }
    }

    fn ev(s: &str) -> Value {
        let mut sc = Scope::new();
        sc.insert("Speed".into(), Value::Num(4.0));
        sc.insert("Name".into(), Value::Str(Some("Pig".into())));
        sc.insert("Flag".into(), Value::Bool(true));
        eval(s, &sc, &mut Half).unwrap()
    }

    #[test]
    fn precedence_and_types() {
        assert_eq!(ev("1 + 2 * 3"), Value::Num(7.0));
        assert_eq!(ev("2 ** 3 ** 2"), Value::Num(512.0));
        assert_eq!(ev("-2 ** 2"), Value::Num(4.0));
        assert_eq!(ev("Speed * 0.5 > 1 && Flag"), Value::Bool(true));
        assert_eq!(ev("7 & 3 | 8"), Value::Num(11.0));
        assert_eq!(ev("!isEmpty(Name)"), Value::Bool(true));
        assert_eq!(ev("[Speed, 2]"), Value::Nums(vec![4.0, 2.0]));
        assert_eq!(ev("makeRange(Speed)"), Value::Nums(vec![4.0, 4.0]));
        assert_eq!(ev("randomInRange(2, 4)"), Value::Num(3.0));
        assert_eq!(ev("max(1, min(5, Speed))"), Value::Num(4.0));
        assert!(eval("Name + 1", &Scope::new(), &mut Half).is_err());
        assert!(parse("random() * 2").unwrap().is_variant());
    }
}
