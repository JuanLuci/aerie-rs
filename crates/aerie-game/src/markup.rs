//! Text markup in translated and server strings (spec client-19):
//! `<b>`, `<i>`, `<u>`, `<s>`, `<color is="#rrggbb">`, `<a href="...">`,
//! `<msg key="..."/>` and `<item is="..." displayName="..."/>`, nested
//! with a style stack. A backslash makes the next character literal;
//! anything else in angle brackets stays text.

/// The style of a run of text.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    /// `0xRRGGBB` when a colour tag applies.
    pub color: Option<u32>,
    /// The link target when inside `<a href>`.
    pub link: Option<String>,
    /// True for an item reference.
    pub item: bool,
}

/// A piece of text drawn with one style.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub text: String,
    pub style: Style,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Bold,
    Italic,
    Underline,
    Strike,
    Color,
    Link,
}

/// Parses `text` into styled runs. `translate` resolves `<msg key>`
/// (whose result is parsed too) and `item_name` gives an item's name
/// for `<item is>` when no `displayName` is given.
pub fn parse(
    text: &str,
    translate: &dyn Fn(&str) -> Option<String>,
    item_name: &dyn Fn(&str) -> Option<String>,
) -> Vec<Run> {
    let mut p = Parser {
        runs: Vec::new(),
        stack: Vec::new(),
        buf: String::new(),
    };
    p.parse(text, translate, item_name, 0);
    p.flush();
    p.runs
}

/// The text without markup.
pub fn plain(
    text: &str,
    translate: &dyn Fn(&str) -> Option<String>,
    item_name: &dyn Fn(&str) -> Option<String>,
) -> String {
    parse(text, translate, item_name)
        .into_iter()
        .map(|r| r.text)
        .collect()
}

struct Parser {
    runs: Vec<Run>,
    stack: Vec<(Kind, Style)>,
    buf: String,
}

impl Parser {
    fn style(&self) -> Style {
        self.stack
            .last()
            .map(|(_, s)| s.clone())
            .unwrap_or_default()
    }

    fn flush(&mut self) {
        if self.buf.is_empty() {
            return;
        }
        let text = std::mem::take(&mut self.buf);
        let style = self.style();
        match self.runs.last_mut() {
            Some(last) if last.style == style => last.text.push_str(&text),
            _ => self.runs.push(Run { text, style }),
        }
    }

    fn open(&mut self, kind: Kind, change: impl FnOnce(&mut Style)) {
        self.flush();
        let mut s = self.style();
        change(&mut s);
        self.stack.push((kind, s));
    }

    fn close(&mut self, kind: Kind) {
        self.flush();
        if let Some(i) = self.stack.iter().rposition(|(k, _)| *k == kind) {
            self.stack.truncate(i);
        }
    }

    fn parse(
        &mut self,
        text: &str,
        translate: &dyn Fn(&str) -> Option<String>,
        item_name: &dyn Fn(&str) -> Option<String>,
        depth: u32,
    ) {
        let mut i = 0;
        while i < text.len() {
            let rest = &text[i..];
            let c = rest.chars().next().expect("non-empty");
            if c == '\\' {
                if let Some(next) = rest[1..].chars().next() {
                    self.buf.push(next);
                    i += 1 + next.len_utf8();
                } else {
                    i += 1;
                }
                continue;
            }
            if c == '<'
                && let Some(len) = self.tag(rest, translate, item_name, depth)
            {
                i += len;
                continue;
            }
            self.buf.push(c);
            i += c.len_utf8();
        }
    }

    /// Handles a tag at the start of `s`; returns its length, or None when
    /// it is not a known tag (then it stays text).
    fn tag(
        &mut self,
        s: &str,
        translate: &dyn Fn(&str) -> Option<String>,
        item_name: &dyn Fn(&str) -> Option<String>,
        depth: u32,
    ) -> Option<usize> {
        const SIMPLE: [(&str, &str, Kind); 4] = [
            ("<b>", "</b>", Kind::Bold),
            ("<i>", "</i>", Kind::Italic),
            ("<u>", "</u>", Kind::Underline),
            ("<s>", "</s>", Kind::Strike),
        ];
        for (open, close, kind) in SIMPLE {
            if s.starts_with(open) {
                self.open(kind, |st| match kind {
                    Kind::Bold => st.bold = true,
                    Kind::Italic => st.italic = true,
                    Kind::Underline => st.underline = true,
                    _ => st.strike = true,
                });
                return Some(open.len());
            }
            if s.starts_with(close) {
                self.close(kind);
                return Some(close.len());
            }
        }
        if s.starts_with("</color>") {
            self.close(Kind::Color);
            return Some("</color>".len());
        }
        if s.starts_with("</a>") {
            self.close(Kind::Link);
            return Some("</a>".len());
        }
        if let Some((attrs, len, _)) = element(s, "color") {
            let hex = attr(&attrs, "is")?;
            let color = parse_color(&hex)?;
            self.open(Kind::Color, |st| st.color = Some(color));
            return Some(len);
        }
        if let Some((attrs, len, _)) = element(s, "a") {
            let href = attr(&attrs, "href")?;
            self.open(Kind::Link, |st| st.link = Some(href));
            return Some(len);
        }
        if let Some((attrs, len, true)) = element(s, "msg") {
            let key = attr(&attrs, "key")?;
            if depth < 8
                && let Some(t) = translate(&key)
            {
                self.parse(&t, translate, item_name, depth + 1);
            } else {
                self.buf.push_str(&key);
            }
            return Some(len);
        }
        if let Some((attrs, len, true)) = element(s, "item") {
            let id = attr(&attrs, "is")?;
            let name = attr(&attrs, "displayName")
                .or_else(|| item_name(&id))
                .unwrap_or(id);
            self.flush();
            let mut st = self.style();
            st.item = true;
            self.runs.push(Run {
                text: format!("[{name}]"),
                style: st,
            });
            return Some(len);
        }
        None
    }
}

/// `<name attr="v" ...>` or `<name ... />` at the start of `s`: the
/// attribute text, the tag length, and whether it closes itself.
fn element(s: &str, name: &str) -> Option<(String, usize, bool)> {
    let rest = s.strip_prefix('<')?.strip_prefix(name)?;
    if !rest.starts_with(' ') {
        return None;
    }
    let end = find_tag_end(rest)?;
    let inner = &rest[..end];
    let (attrs, self_closing) = match inner.strip_suffix('/') {
        Some(a) => (a, true),
        None => (inner, false),
    };
    Some((attrs.to_string(), 1 + name.len() + end + 1, self_closing))
}

/// The index of the `>` that ends a tag, skipping quoted values.
fn find_tag_end(s: &str) -> Option<usize> {
    let mut quote: Option<char> = None;
    for (i, c) in s.char_indices() {
        match (quote, c) {
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), c) if c == q => quote = None,
            (None, '>') => return Some(i),
            _ => {}
        }
    }
    None
}

/// The value of `name="..."` (or single quotes) in an attribute list.
fn attr(attrs: &str, name: &str) -> Option<String> {
    let mut rest = attrs;
    while let Some(pos) = rest.find(name) {
        let before_ok = pos == 0 || rest[..pos].ends_with(' ');
        let after = &rest[pos + name.len()..];
        if before_ok && let Some(v) = after.strip_prefix('=') {
            let q = v.chars().next()?;
            if q == '"' || q == '\'' {
                let v = &v[1..];
                let end = v.find(q)?;
                return Some(v[..end].to_string());
            }
        }
        rest = after;
    }
    None
}

/// `#rrggbb` (or `#rgb`) to `0xRRGGBB`.
pub fn parse_color(s: &str) -> Option<u32> {
    let h = s.trim().strip_prefix('#')?;
    match h.len() {
        6 => u32::from_str_radix(h, 16).ok(),
        3 => {
            let v = u32::from_str_radix(h, 16).ok()?;
            let (r, g, b) = ((v >> 8) & 0xf, (v >> 4) & 0xf, v & 0xf);
            Some(((r * 17) << 16) | ((g * 17) << 8) | (b * 17))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn none(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn colour_tag_is_not_shown() {
        let r = parse(
            r##"Lose <color is="#be1717">10%</color> of items"##,
            &none,
            &none,
        );
        assert_eq!(r.len(), 3);
        assert_eq!(r[0].text, "Lose ");
        assert_eq!(r[1].text, "10%");
        assert_eq!(r[1].style.color, Some(0xbe1717));
        assert_eq!(r[2].text, " of items");
        assert_eq!(r[2].style.color, None);
    }

    #[test]
    fn styles_nest() {
        let r = parse(
            r##"<b><color is="#f1ba50">Off</color></b>: x"##,
            &none,
            &none,
        );
        assert_eq!(r[0].text, "Off");
        assert!(r[0].style.bold);
        assert_eq!(r[0].style.color, Some(0xf1ba50));
        assert_eq!(r[1].text, ": x");
        assert!(!r[1].style.bold);
    }

    #[test]
    fn unknown_tags_stay_text() {
        assert_eq!(
            plain("/give <player> <item>", &none, &none),
            "/give <player> <item>"
        );
    }

    #[test]
    fn backslash_escapes() {
        assert_eq!(plain(r"\<b>not bold", &none, &none), "<b>not bold");
    }

    #[test]
    fn msg_inserts_and_parses_the_translation() {
        let tr = |k: &str| (k == "x.y").then(|| "<i>hi</i>".to_string());
        let r = parse(r#"say <msg key="x.y"/>!"#, &tr, &none);
        assert_eq!(plain(r#"say <msg key="x.y"/>!"#, &tr, &none), "say hi!");
        assert!(r.iter().any(|run| run.text == "hi" && run.style.italic));
    }

    #[test]
    fn item_reference() {
        let name = |id: &str| (id == "Ingredient_Stick").then(|| "Stick".to_string());
        assert_eq!(
            plain(r#"Need <item is="Ingredient_Stick"/>"#, &none, &name),
            "Need [Stick]"
        );
        assert_eq!(
            plain(r#"<item is="X" displayName="Thing"/>"#, &none, &name),
            "[Thing]"
        );
    }

    #[test]
    fn links() {
        let r = parse(r#"<a href="https://x.y">site</a>"#, &none, &none);
        assert_eq!(r[0].style.link.as_deref(), Some("https://x.y"));
    }

    #[test]
    fn short_colours() {
        assert_eq!(parse_color("#f00"), Some(0xff0000));
        assert_eq!(parse_color("nope"), None);
    }
}
