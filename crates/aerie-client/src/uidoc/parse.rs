//! Reads the game's interface language (`.ui` files in the player's
//! Assets.zip, and the inline pieces a server sends): imports (`$C =
//! "../Common.ui";`), definitions (`@Name = value;`), and elements
//! (`Group #Id { Prop: value; @Param = value; Child { … } }`). Written from
//! the files' own shape; nothing of the game's code.

use anyhow::{Result, bail};

/// A value as written.
#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    Num(f64),
    Str(String),
    /// RGBA, 0..1.
    Color([f32; 4]),
    /// A bare word: an enum value, `true`, `false`.
    Word(String),
    /// `%key.of.a.translation`.
    Text(String),
    /// `@Name` (`doc: None`) or `$Doc.@Name`.
    Ref {
        doc: Option<String>,
        name: String,
    },
    /// `( Key: value, …value… )`, maybe after a type name (`PatchStyle(…)`).
    Tuple(Vec<Entry>),
    /// An element used as a value (`@TextButton = TextButton { … };`).
    Elem(Box<Elem>),
    /// `a + b`, `a - b`, `a * b`.
    Op(Box<Expr>, char, Box<Expr>),
    /// `[a, b, …]`: a list of values (the menu music's tracks).
    List(Vec<Expr>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    Field(String, Expr),
    /// `...value`: the fields of another tuple.
    Spread(Expr),
}

/// What an element is made from.
#[derive(Clone, Debug, PartialEq)]
pub enum Head {
    /// A kind of control: `Group`, `Label`, `TextButton`…
    Kind(String),
    /// A template: `@Name` or `$Doc.@Name`.
    Template { doc: Option<String>, name: String },
    /// `#Id { … }`: more for a child the template already has.
    Child,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Elem {
    pub head: Head,
    pub id: Option<String>,
    pub props: Vec<(String, Expr)>,
    /// `@Param = value;` inside the element.
    pub params: Vec<(String, Expr)>,
    pub children: Vec<Elem>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Doc {
    pub imports: Vec<(String, String)>,
    pub defs: Vec<(String, Expr)>,
    pub roots: Vec<Elem>,
}

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Ident(String),
    Num(f64),
    Str(String),
    /// `#` and what follows (a colour or an id).
    Hash(String),
    At(String),
    Dollar(String),
    Percent(String),
    Sym(char),
    Ellipsis,
}

fn lex(src: &str) -> Result<Vec<Tok>> {
    let c: Vec<char> = src.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    let word = |i: &mut usize, extra: &str| {
        let s = *i;
        while *i < c.len() && (c[*i].is_alphanumeric() || c[*i] == '_' || extra.contains(c[*i])) {
            *i += 1;
        }
        c[s..*i].iter().collect::<String>()
    };
    while i < c.len() {
        let ch = c[i];
        if ch.is_whitespace() || ch == '\u{feff}' {
            i += 1;
        } else if ch == '/' && c.get(i + 1) == Some(&'/') {
            while i < c.len() && c[i] != '\n' {
                i += 1;
            }
        } else if ch == '/' && c.get(i + 1) == Some(&'*') {
            i += 2;
            while i + 1 < c.len() && !(c[i] == '*' && c[i + 1] == '/') {
                i += 1;
            }
            i += 2;
        } else if ch == '"' {
            i += 1;
            let mut s = String::new();
            while i < c.len() && c[i] != '"' {
                if c[i] == '\\' && i + 1 < c.len() {
                    i += 1;
                    s.push(match c[i] {
                        'n' => '\n',
                        't' => '\t',
                        o => o,
                    });
                } else {
                    s.push(c[i]);
                }
                i += 1;
            }
            i += 1;
            out.push(Tok::Str(s));
        } else if ch.is_ascii_digit()
            || (ch == '-'
                && c.get(i + 1)
                    .is_some_and(|d| d.is_ascii_digit() || *d == '.'))
            || (ch == '.' && c.get(i + 1).is_some_and(|d| d.is_ascii_digit()))
        {
            let s = i;
            i += 1;
            while i < c.len() && (c[i].is_ascii_digit() || c[i] == '.') {
                i += 1;
            }
            let t: String = c[s..i].iter().collect();
            out.push(Tok::Num(t.parse().unwrap_or(0.0)));
        } else if ch == '.' && c.get(i + 1) == Some(&'.') && c.get(i + 2) == Some(&'.') {
            i += 3;
            out.push(Tok::Ellipsis);
        } else if ch == '#' {
            i += 1;
            out.push(Tok::Hash(word(&mut i, "")));
        } else if ch == '@' {
            i += 1;
            out.push(Tok::At(word(&mut i, "")));
        } else if ch == '$' {
            i += 1;
            out.push(Tok::Dollar(word(&mut i, "")));
        } else if ch == '%' {
            i += 1;
            out.push(Tok::Percent(word(&mut i, ".-")));
        } else if ch.is_alphabetic() || ch == '_' {
            out.push(Tok::Ident(word(&mut i, "")));
        } else {
            out.push(Tok::Sym(ch));
            i += 1;
        }
    }
    Ok(out)
}

struct P {
    t: Vec<Tok>,
    i: usize,
}

impl P {
    fn peek(&self) -> Option<&Tok> {
        self.t.get(self.i)
    }
    fn peek2(&self) -> Option<&Tok> {
        self.t.get(self.i + 1)
    }
    fn next(&mut self) -> Option<Tok> {
        let t = self.t.get(self.i).cloned();
        self.i += 1;
        t
    }
    fn sym(&self, c: char) -> bool {
        self.peek() == Some(&Tok::Sym(c))
    }
    fn eat(&mut self, c: char) -> bool {
        if self.sym(c) {
            self.i += 1;
            true
        } else {
            false
        }
    }
    fn expect(&mut self, c: char) -> Result<()> {
        if self.eat(c) {
            Ok(())
        } else {
            bail!(
                "expected '{c}' at token {}, found {:?}",
                self.i,
                self.peek()
            )
        }
    }

    fn doc(&mut self) -> Result<Doc> {
        let mut d = Doc::default();
        while self.peek().is_some() {
            if self.eat(';') {
                continue;
            }
            match (self.peek().cloned(), self.peek2().cloned()) {
                (Some(Tok::Dollar(name)), Some(Tok::Sym('='))) => {
                    self.i += 2;
                    let Some(Tok::Str(path)) = self.next() else {
                        bail!("an import wants a file name");
                    };
                    d.imports.push((name, path));
                }
                (Some(Tok::At(name)), Some(Tok::Sym('='))) => {
                    self.i += 2;
                    let v = self.expr()?;
                    d.defs.push((name, v));
                }
                _ => d.roots.push(self.elem()?),
            }
        }
        Ok(d)
    }

    /// `Kind #Id { … }`, `@T #Id { … }`, `$D.@T { … }` or `#Id { … }`.
    fn elem(&mut self) -> Result<Elem> {
        let head = match self.next() {
            Some(Tok::Ident(k)) => Head::Kind(k),
            Some(Tok::At(n)) => Head::Template { doc: None, name: n },
            Some(Tok::Dollar(d)) => {
                self.expect('.')?;
                let Some(Tok::At(n)) = self.next() else {
                    bail!("expected @Template after ${d}.");
                };
                Head::Template {
                    doc: Some(d),
                    name: n,
                }
            }
            Some(Tok::Hash(id)) => {
                let mut e = self.body(Head::Child)?;
                e.id = Some(id);
                return Ok(e);
            }
            t => bail!("expected an element, found {t:?}"),
        };
        let id = match self.peek() {
            Some(Tok::Hash(id)) => {
                let id = id.clone();
                self.i += 1;
                Some(id)
            }
            _ => None,
        };
        let mut e = self.body(head)?;
        e.id = id;
        Ok(e)
    }

    fn body(&mut self, head: Head) -> Result<Elem> {
        let mut e = Elem {
            head,
            id: None,
            props: Vec::new(),
            params: Vec::new(),
            children: Vec::new(),
        };
        self.expect('{')?;
        while !self.eat('}') {
            if self.peek().is_none() {
                bail!("an element is not closed");
            }
            if self.eat(';') {
                continue;
            }
            match (self.peek().cloned(), self.peek2().cloned()) {
                (Some(Tok::Ident(name)), Some(Tok::Sym(':'))) => {
                    self.i += 2;
                    let v = self.expr()?;
                    e.props.push((name, v));
                }
                (Some(Tok::At(name)), Some(Tok::Sym('='))) => {
                    self.i += 2;
                    let v = self.expr()?;
                    e.params.push((name, v));
                }
                _ => e.children.push(self.elem()?),
            }
        }
        Ok(e)
    }

    /// A sum of products: `*` and `/` bind tighter than `+` and `-`
    /// (`@Size * @PerRow + @Gap` and `@Gap + @Size * 2` both as meant).
    fn expr(&mut self) -> Result<Expr> {
        let mut a = self.product()?;
        loop {
            let op = match self.peek() {
                Some(Tok::Sym(c @ ('+' | '-'))) => *c,
                // `a -9` lexes as a negative number: still a subtraction.
                Some(Tok::Num(n)) if *n < 0.0 && !matches!(a, Expr::Tuple(_)) => {
                    let n = *n;
                    self.i += 1;
                    a = Expr::Op(Box::new(a), '+', Box::new(Expr::Num(n)));
                    continue;
                }
                _ => break,
            };
            self.i += 1;
            let b = self.product()?;
            a = Expr::Op(Box::new(a), op, Box::new(b));
        }
        Ok(a)
    }

    fn product(&mut self) -> Result<Expr> {
        let mut a = self.term()?;
        while let Some(Tok::Sym(c @ ('*' | '/'))) = self.peek() {
            let op = *c;
            self.i += 1;
            let b = self.term()?;
            a = Expr::Op(Box::new(a), op, Box::new(b));
        }
        Ok(a)
    }

    fn term(&mut self) -> Result<Expr> {
        Ok(match self.next() {
            Some(Tok::Num(n)) => Expr::Num(n),
            Some(Tok::Str(s)) => Expr::Str(s),
            Some(Tok::Percent(k)) => Expr::Text(k),
            Some(Tok::Hash(h)) => {
                let mut rgba = hex(&h).unwrap_or([1.0; 4]);
                // `#rrggbb(alpha)`.
                if self.sym('(')
                    && let Some(Tok::Num(a)) = self.peek2().cloned()
                {
                    self.i += 2;
                    self.expect(')')?;
                    rgba[3] = a as f32;
                }
                Expr::Color(rgba)
            }
            Some(Tok::At(n)) => Expr::Ref { doc: None, name: n },
            Some(Tok::Dollar(d)) => {
                self.expect('.')?;
                let Some(Tok::At(n)) = self.next() else {
                    bail!("expected @Name after ${d}.");
                };
                Expr::Ref {
                    doc: Some(d),
                    name: n,
                }
            }
            Some(Tok::Sym('[')) => {
                let mut items = Vec::new();
                while !self.eat(']') {
                    if self.peek().is_none() {
                        bail!("a list is not closed");
                    }
                    if self.eat(',') {
                        continue;
                    }
                    items.push(self.expr()?);
                }
                Expr::List(items)
            }
            // A tuple (`(Width: 10)`, `()`, `(...@Style, …)`), or brackets
            // around a sum (`@Size + (2 * @Padding)`).
            Some(Tok::Sym('(')) => {
                let tuple = match (self.peek(), self.peek2()) {
                    (Some(Tok::Sym(')')) | Some(Tok::Ellipsis), _) => true,
                    (Some(Tok::Ident(_)), Some(Tok::Sym(':'))) => true,
                    _ => false,
                };
                if tuple {
                    self.tuple()?
                } else {
                    let e = self.expr()?;
                    if !self.eat(')') {
                        bail!("a bracketed value is not closed");
                    }
                    e
                }
            }
            Some(Tok::Ident(w)) => {
                if self.eat('(') {
                    // A typed tuple: the type name is not needed.
                    self.tuple()?
                } else if self.sym('{') || matches!(self.peek(), Some(Tok::Hash(_))) {
                    self.i -= 1;
                    Expr::Elem(Box::new(self.elem()?))
                } else {
                    Expr::Word(w)
                }
            }
            t => bail!("expected a value, found {t:?}"),
        })
    }

    /// After `(`: entries up to `)`.
    fn tuple(&mut self) -> Result<Expr> {
        let mut v = Vec::new();
        while !self.eat(')') {
            if self.peek().is_none() {
                bail!("a tuple is not closed");
            }
            if self.eat(',') {
                continue;
            }
            if self.peek() == Some(&Tok::Ellipsis) {
                self.i += 1;
                v.push(Entry::Spread(self.expr()?));
                continue;
            }
            let Some(Tok::Ident(k)) = self.next() else {
                let after = match v.last() {
                    Some(Entry::Field(k, _)) => format!(" after field {k}"),
                    Some(Entry::Spread(_)) => " after a spread".to_owned(),
                    None => " at its start".to_owned(),
                };
                let at = self.i.saturating_sub(1);
                let near: Vec<String> = self.t[at..(at + 4).min(self.t.len())]
                    .iter()
                    .map(|t| format!("{t:?}"))
                    .collect();
                bail!(
                    "expected a field name in a tuple{after}, found {}",
                    near.join(" ")
                );
            };
            self.expect(':')?;
            v.push(Entry::Field(k, self.expr()?));
        }
        Ok(Expr::Tuple(v))
    }
}

/// `rgb`, `rrggbb` or `rrggbbaa` (sRGB as written), as the linear colour the
/// renderer takes.
pub fn hex(h: &str) -> Option<[f32; 4]> {
    let [r, g, b, a] = hex_srgb(h)?;
    let lin = |v: f32| {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    Some([lin(r), lin(g), lin(b), a])
}

fn hex_srgb(h: &str) -> Option<[f32; 4]> {
    let d: Vec<u32> = h.chars().map(|c| c.to_digit(16)).collect::<Option<_>>()?;
    let b = |i: usize| (d[i] * 16 + d[i + 1]) as f32 / 255.0;
    match d.len() {
        3 => Some([
            d[0] as f32 / 15.0,
            d[1] as f32 / 15.0,
            d[2] as f32 / 15.0,
            1.0,
        ]),
        6 => Some([b(0), b(2), b(4), 1.0]),
        8 => Some([b(0), b(2), b(4), b(6)]),
        _ => None,
    }
}

pub fn parse(src: &str) -> Result<Doc> {
    P { t: lex(src)?, i: 0 }.doc()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tuple_entry_that_is_not_a_field_says_what_it_found() {
        let e = parse("@A = ( Size: 2, 5 );").unwrap_err().to_string();
        // Brackets around a sum are not a tuple.
        assert!(parse("@H = 74 + (2 * $C.@Pad); @W = (3 + 4) * 2;").is_ok());
        // A list of tuples.
        assert!(
            parse("@M = [ (SoundPath: \"a.ogg\", Volume: -12), (SoundPath: \"b.ogg\") ];").is_ok()
        );
        assert!(
            e.contains("after field Size") && e.contains("Num(5.0)"),
            "{e}"
        );
    }

    #[test]
    fn the_official_huds_syntax_parses() {
        // Forms the official client's HUD documents use: a sound tuple with
        // a negative volume, a leading minus before an imported constant,
        // a style built by its type's name, a tuple spreading an imported
        // one, products of imported constants.
        let cases = [
            "@HotbarUp = ( SoundPath: \"../../Sounds/Hotbar_Up.ogg\", Volume: -14 );",
            "$InGame = \"../Common.ui\"; @X = -28 - $InGame.@DefaultItemSlotSize;",
            "@G = ItemGridStyle( SlotSize: @DefaultItemSlotSize, SlotSpacing: 2 );",
            "$InGame = \"../Common.ui\"; @S = ( ...$InGame.@DefaultItemGridStyle, SlotBackground: \"../Pages/Inventory/SpecialSlot.png\" );",
            "$InGame = \"../Common.ui\"; @W = $InGame.@DefaultItemSlotSize * $InGame.@DefaultItemSlotsPerRow + $InGame.@DefaultItemGridPadding * 2;",
            "Group { Anchor: (Bottom: @A + @B, Width: @W); Background: \"HotbarDivider.png\"; }",
        ];
        for c in cases {
            if let Err(e) = parse(c) {
                panic!("{c}: {e:#}");
            }
        }
    }

    #[test]
    fn a_page_with_a_template_and_a_child_override() {
        let d = parse(
            r#"$C = "../Common.ui";
            @Pad = @Inner + 9;
            // a comment
            $C.@Container #Box {
              Anchor: (Width: 1050, Height: -7);
              #Title { Label { Text: %server.title; Style: (...@S, FontSize: 15); } }
            }
            Group { Background: #000000(0.45); LayoutMode: Top; }"#,
        )
        .unwrap();
        assert_eq!(d.imports, vec![("C".into(), "../Common.ui".into())]);
        assert!(matches!(&d.defs[0].1, Expr::Op(_, '+', _)));
        let r = &d.roots[0];
        assert_eq!(r.id.as_deref(), Some("Box"));
        assert!(
            matches!(&r.head, Head::Template { doc: Some(c), name } if c == "C" && name == "Container")
        );
        assert_eq!(r.children[0].head, Head::Child);
        assert_eq!(r.children[0].id.as_deref(), Some("Title"));
        let Expr::Tuple(a) = &r.props[0].1 else {
            panic!()
        };
        assert_eq!(a[1], Entry::Field("Height".into(), Expr::Num(-7.0)));
        let bg = &d.roots[1].props[0].1;
        assert_eq!(*bg, Expr::Color([0.0, 0.0, 0.0, 0.45]));
        assert_eq!(hex("ffffff"), Some([1.0; 4]));
    }

    #[test]
    fn every_ui_file_of_the_assets_parses() {
        let Some(path) = std::env::var_os("AERIE_ASSETS") else {
            return;
        };
        let pack = aerie_assets::pack::Pack::open(std::path::Path::new(&path)).unwrap();
        let mut bad = Vec::new();
        let names: Vec<String> = pack
            .list("Common/UI/Custom", ".ui")
            .into_iter()
            .map(str::to_owned)
            .collect();
        for n in &names {
            let src = String::from_utf8_lossy(&pack.read(n).unwrap()).into_owned();
            if let Err(e) = parse(&src) {
                bad.push(format!("{n}: {e}"));
            }
        }
        assert!(
            bad.is_empty(),
            "{} of {} failed:\n{}",
            bad.len(),
            names.len(),
            bad.join("\n")
        );
    }
}
