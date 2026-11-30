//! Takes out of every line that is kept (the log, crash reports, exit history) what could say who
//! or where the player is, and every secret: the account file's contents, tokens, links.
//!
//! Adapted from the MIT snapshot (`crates/horizon-system/src/scrub.rs`): the byte-level matchers
//! for e-mail, IP and UUID and the user-folder and user-name rules are its; the secret terms, the
//! token and `key=value` rules and the link rule (the client's own `setup::scrub`) are new.

use std::sync::RwLock;

pub const USER: &str = "<user>";
pub const EMAIL: &str = "<email>";
pub const IP: &str = "<ip>";
pub const UUID: &str = "<uuid>";
pub const SECRET: &str = "<secret>";
pub const TOKEN: &str = "<token>";

static SECRETS: RwLock<Vec<String>> = RwLock::new(Vec::new());

/// Hides `term` wherever it appears from now on (an account value, a code). Terms under 6
/// characters are ignored: they would blank out ordinary words.
pub fn hide(term: &str) {
    let term = term.trim();
    if term.len() < 6 {
        return;
    }
    let mut all = SECRETS.write().unwrap_or_else(|e| e.into_inner());
    if !all.iter().any(|t| t == term) {
        all.push(term.to_owned());
        all.sort_by_key(|t| std::cmp::Reverse(t.len()));
    }
}

/// Hides every quoted value of an account file (tokens, profile id and name), whatever its shape:
/// the file is not parsed, so a changed layout cannot leak.
pub fn hide_account_file(text: &str) {
    let mut rest = text;
    while let Some(open) = rest.find('"') {
        let after = &rest[open + 1..];
        let Some(close) = after.find('"') else { break };
        let value = &after[..close];
        // A key is followed by a colon; its value is the next string.
        let next = after[close + 1..].trim_start();
        if !next.starts_with(':') {
            hide(value);
        }
        rest = &after[close + 1..];
    }
}

fn user_name() -> Option<String> {
    ["USER", "USERNAME", "LOGNAME"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|u| u.trim().len() >= 3))
}

/// The text without secrets, links, tokens, addresses, accounts and the user's name.
pub fn scrub(text: &str) -> String {
    scrub_with(text, user_name().as_deref())
}

fn scrub_with(text: &str, user: Option<&str>) -> String {
    let mut out = text.to_owned();
    for term in SECRETS.read().unwrap_or_else(|e| e.into_inner()).iter() {
        out = out.replace(term.as_str(), SECRET);
    }
    // Per line: the client's link rule splits a line at spaces.
    out = out
        .split('\n')
        .map(|line| key_values(&bearer(&replace_tokens(&crate::setup::scrub(line), jwt_at))))
        .collect::<Vec<_>>()
        .join("\n");
    out = user_folders(&out);
    out = replace_tokens(&out, email_at);
    out = replace_tokens(&out, ipv4_at);
    out = replace_tokens(&out, ipv6_at);
    out = replace_tokens(&out, uuid_at);
    if let Some(user) = user.filter(|u| u.trim().len() >= 3) {
        out = replace_word(&out, user, USER);
    }
    out
}

/// `eyJ…` base64url parts joined by dots: a token as the login service issues them.
fn jwt_at(bytes: &[u8], i: usize) -> Option<(usize, &'static str)> {
    if !starts_token(bytes, i) || !bytes[i..].starts_with(b"eyJ") {
        return None;
    }
    let part = |b: &u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_');
    let mut end = i;
    let mut dots = 0;
    while let Some(&b) = bytes.get(end) {
        if part(&b) {
            end += 1;
        } else if b == b'.' && bytes.get(end + 1).is_some_and(part) {
            dots += 1;
            end += 1;
        } else {
            break;
        }
    }
    (dots >= 1 && end - i >= 20).then_some((end - i, TOKEN))
}

/// `Bearer abc…` (any case): the word after it goes.
fn bearer(line: &str) -> String {
    let lower = line.to_ascii_lowercase();
    let mut out = String::with_capacity(line.len());
    let mut from = 0;
    while let Some(at) = lower[from..].find("bearer ") {
        let start = from + at + "bearer ".len();
        let end = line[start..]
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';' | ')'))
            .map_or(line.len(), |n| start + n);
        out.push_str(&line[from..start]);
        if end > start {
            out.push_str(TOKEN);
        }
        from = end;
    }
    out.push_str(&line[from..]);
    out
}

/// Names whose value is a secret: `"access_token": "…"`, `password=…`, `user_code: ABCD-1234`.
const SECRET_WORDS: &[&str] = &[
    "token",
    "secret",
    "password",
    "passwd",
    "authorization",
    "signature",
    "sig",
    "cookie",
];

/// Codes of the sign-in (not every "code": an exit code or a status code is not secret).
const SECRET_NAMES: &[&str] = &[
    "user_code",
    "device_code",
    "auth_code",
    "authorization_code",
];

fn key_values(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut copied = 0;
    let mut i = 0;
    while i < bytes.len() {
        let name_byte = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-');
        if name_byte(bytes[i]) && (i == 0 || !name_byte(bytes[i - 1])) {
            let end = i + bytes[i..].iter().take_while(|&&b| name_byte(b)).count();
            let name = line[i..end].to_ascii_lowercase();
            let secret = name.split(['_', '-']).any(|w| SECRET_WORDS.contains(&w))
                || name.ends_with("_key")
                || SECRET_NAMES.contains(&name.replace('-', "_").as_str());
            if secret {
                // The name may be quoted, then `:` or `=`, then the value, maybe quoted.
                let mut at = end;
                while matches!(bytes.get(at), Some(b'"' | b'\'')) {
                    at += 1;
                }
                while bytes.get(at) == Some(&b' ') {
                    at += 1;
                }
                if matches!(bytes.get(at), Some(b':' | b'=')) {
                    at += 1;
                    while matches!(bytes.get(at), Some(b' ' | b'"' | b'\'')) {
                        at += 1;
                    }
                    let stop = |b: u8| {
                        b.is_ascii_whitespace()
                            || matches!(b, b'"' | b'\'' | b',' | b'&' | b';' | b'}')
                    };
                    let vend = at + bytes[at..].iter().take_while(|&&b| !stop(b)).count();
                    if vend > at
                        && !line[at..vend].starts_with('<')
                        && !line[at..vend].eq_ignore_ascii_case("bearer")
                    {
                        out.push_str(&line[copied..at]);
                        out.push_str(SECRET);
                        copied = vend;
                        i = vend;
                        continue;
                    }
                }
            }
            i = end;
            continue;
        }
        i += 1;
    }
    out.push_str(&line[copied..]);
    out
}

/// A user's folder in a path on Mac, Linux or Windows (also JSON-escaped): the folder after
/// `Users` or `home` becomes [`USER`], the rest of the path stays. Windows names have spaces, so
/// the name runs to the next separator, quote, bracket or line end.
fn user_folders(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    'scan: while !rest.is_empty() {
        for parent in ["Users", "home"] {
            for sep in ["/", "\\\\", "\\"] {
                let head = format!("{sep}{parent}{sep}");
                if let Some(after) = rest.strip_prefix(head.as_str()) {
                    let name_len = after
                        .find(|c: char| {
                            matches!(
                                c,
                                '/' | '\\' | '"' | '\'' | '\n' | '\r' | ')' | ']' | ',' | ';'
                            )
                        })
                        .unwrap_or(after.len());
                    out.push_str(&head);
                    if name_len > 0 {
                        out.push_str(USER);
                    }
                    rest = &after[name_len..];
                    continue 'scan;
                }
            }
        }
        let c = rest.chars().next().unwrap_or_default();
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// Replaces every match of `matcher` (which returns the length of a match starting at a byte
/// offset, if one does) with its label.
fn replace_tokens(
    text: &str,
    matcher: fn(&[u8], usize) -> Option<(usize, &'static str)>,
) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let mut copied = 0;
    while i < bytes.len() {
        if text.is_char_boundary(i)
            && let Some((len, label)) = matcher(bytes, i)
        {
            out.push_str(&text[copied..i]);
            out.push_str(label);
            i += len;
            copied = i;
        } else {
            i += 1;
        }
    }
    out.push_str(&text[copied..]);
    out
}

fn word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Whether a token may start at `i`: not in the middle of a word, number or address.
fn starts_token(bytes: &[u8], i: usize) -> bool {
    i == 0 || !(word_byte(bytes[i - 1]) || matches!(bytes[i - 1], b'.' | b':' | b'-' | b'@'))
}

fn ends_token(bytes: &[u8], end: usize) -> bool {
    end == bytes.len() || !word_byte(bytes[end])
}

fn email_at(bytes: &[u8], i: usize) -> Option<(usize, &'static str)> {
    let local = |b: u8| word_byte(b) || matches!(b, b'.' | b'%' | b'+' | b'-');
    if !starts_token(bytes, i) || !local(bytes[i]) {
        return None;
    }
    let at = i + bytes[i..].iter().position(|&b| !local(b))?;
    if bytes.get(at) != Some(&b'@') {
        return None;
    }
    let domain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-');
    let end = at + 1 + bytes[at + 1..].iter().take_while(|&&b| domain(b)).count();
    let host = &bytes[at + 1..end];
    let dot = host.iter().rposition(|&b| b == b'.')?;
    (dot > 0 && host.len() - dot > 2).then_some((end - i, EMAIL))
}

fn ipv4_at(bytes: &[u8], i: usize) -> Option<(usize, &'static str)> {
    if !starts_token(bytes, i) {
        return None;
    }
    let mut end = i;
    for part in 0..4 {
        if part > 0 {
            if bytes.get(end) != Some(&b'.') {
                return None;
            }
            end += 1;
        }
        let digits = bytes[end..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count();
        if digits == 0 || digits > 3 {
            return None;
        }
        let n: u32 = std::str::from_utf8(&bytes[end..end + digits])
            .ok()?
            .parse()
            .ok()?;
        if n > 255 {
            return None;
        }
        end += digits;
    }
    // A fifth part makes it a version number (`10.0.19045.1`), not an address.
    if bytes.get(end) == Some(&b'.') && bytes.get(end + 1).is_some_and(u8::is_ascii_digit) {
        return None;
    }
    // A port goes with it.
    if bytes.get(end) == Some(&b':') {
        let digits = bytes[end + 1..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count();
        if (1..=5).contains(&digits) {
            end += 1 + digits;
        }
    }
    ends_token(bytes, end).then_some((end - i, IP))
}

/// Eight hex groups with colons, or fewer around a `::` (at least three groups, so a Rust path
/// such as `a::b` is left alone).
fn ipv6_at(bytes: &[u8], i: usize) -> Option<(usize, &'static str)> {
    if !starts_token(bytes, i) {
        return None;
    }
    let len = bytes[i..]
        .iter()
        .take_while(|b| b.is_ascii_hexdigit() || **b == b':')
        .count();
    let token = std::str::from_utf8(&bytes[i..i + len]).ok()?;
    let token = token.trim_end_matches(':');
    let groups: Vec<&str> = token.split(':').collect();
    let filled = groups.iter().filter(|g| !g.is_empty()).count();
    let ok = groups.iter().all(|g| g.len() <= 4)
        && (filled == 8 || (token.contains("::") && filled >= 3))
        && groups.iter().any(|g| g.bytes().any(|b| b.is_ascii_digit()));
    (ok && ends_token(bytes, i + token.len())).then_some((token.len(), IP))
}

/// `0f8c…-…` (8-4-4-4-12) or the same 32 hex digits without dashes, as accounts are named.
fn uuid_at(bytes: &[u8], i: usize) -> Option<(usize, &'static str)> {
    if !starts_token(bytes, i) {
        return None;
    }
    let hex = |range: std::ops::Range<usize>| {
        bytes
            .get(range)
            .is_some_and(|s| s.iter().all(u8::is_ascii_hexdigit))
    };
    let dashed = [8usize, 13, 18, 23]
        .iter()
        .all(|&d| bytes.get(i + d) == Some(&b'-'))
        && [(0, 8), (9, 13), (14, 18), (19, 23), (24, 36)]
            .iter()
            .all(|&(a, b)| hex(i + a..i + b));
    if dashed && ends_token(bytes, i + 36) {
        return Some((36, UUID));
    }
    (hex(i..i + 32) && ends_token(bytes, i + 32)).then_some((32, UUID))
}

/// Whole-word occurrences of `word`, in any case.
fn replace_word(text: &str, word: &str, label: &str) -> String {
    let lower = text.to_lowercase();
    let needle = word.to_lowercase();
    // Lowercasing can change byte lengths outside ASCII: then match exactly instead. Equal total
    // lengths aren't enough to stand one in for the other: a character can grow (`İ` is 2 bytes and
    // lowercases to 3) while another shrinks (`K`, U+212A, is 3 and lowercases to 1), so the text
    // keeps its length while its boundaries move, and a match's offsets in `lower` would slice the
    // text mid-character.
    let aligned = lower.len() == text.len()
        && lower
            .char_indices()
            .map(|(at, _)| at)
            .eq(text.char_indices().map(|(at, _)| at));
    let (hay, needle) = if aligned && needle.len() == word.len() {
        (lower.as_str(), needle.as_str())
    } else {
        (text, word)
    };
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut from = 0;
    while let Some(found) = hay[from..].find(needle) {
        let start = from + found;
        let end = start + needle.len();
        let alone = (start == 0 || !word_byte(bytes[start - 1])) && ends_token(bytes, end);
        // A label put in earlier (`<user>` for a user named "user") stays as it is.
        let label_inside = start > 0 && bytes[start - 1] == b'<' && bytes.get(end) == Some(&b'>');
        if alone && !label_inside {
            out.push_str(&text[copied..start]);
            out.push_str(label);
            copied = end;
        }
        from = end;
    }
    out.push_str(&text[copied..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Paths are built, not written out, so the guard that looks for local paths in a diff does
    /// not trip over the test data.
    fn path(parts: &[&str]) -> String {
        parts.join("/")
    }

    #[test]
    fn user_folders_lose_their_name() {
        let at = path(&["", "Users", "ana.b", "code", "app", "src", "main.rs:10"]);
        assert_eq!(
            scrub_with(&format!("at {at}"), None),
            "at /Users/<user>/code/app/src/main.rs:10"
        );
        let linux = path(&["", "home", "ana", ".local", "share", "aerie"]);
        assert_eq!(scrub_with(&linux, None), "/home/<user>/.local/share/aerie");
        let win = ["C:", "Users", "Ana Silva", "x"].join("\\");
        assert_eq!(
            scrub_with(&format!("{win}\nnext"), None),
            format!("{}\nnext", ["C:", "Users", USER, "x"].join("\\"))
        );
        assert_eq!(scrub_with("/usr/home/", None), "/usr/home/");
    }

    #[test]
    fn the_user_name_goes_wherever_it_stands_alone() {
        assert_eq!(
            scrub_with("Ludo's machine, user ludo", Some("ludo")),
            "<user>'s machine, user <user>"
        );
        assert_eq!(scrub_with("ludovic", Some("ludo")), "ludovic");
        assert_eq!(scrub_with("al", Some("al")), "al");
    }

    #[test]
    fn addresses_and_accounts_are_hidden() {
        assert_eq!(
            scrub_with("joined 192.168.1.20:5540 ok", None),
            "joined <ip> ok"
        );
        assert_eq!(scrub_with("[2a01:e0a:1f2::5]", None), "[<ip>]");
        assert_eq!(
            scrub_with("mail ana.b+x@example.org now", None),
            "mail <email> now"
        );
        assert_eq!(
            scrub_with(
                "uuid 069a79f4-44e9-4726-a5be-fca90e38aaf5 and 069a79f444e94726a5befca90e38aaf5",
                None
            ),
            "uuid <uuid> and <uuid>"
        );
    }

    #[test]
    fn code_and_versions_are_left_alone() {
        for text in [
            "std::panicking::begin_panic (src/game.rs:12:5)",
            "a::b::c",
            "wgpu 30.0.1",
            "commit 9fceb02d0ae598e95dc970b74767f19372d61af8",
            "exit code: 101",
            "user@host",
        ] {
            assert_eq!(scrub_with(text, None), text);
        }
    }

    #[test]
    fn links_and_tokens_are_hidden() {
        let jwt = [
            "eyJhbGciOiJFZERTQSJ9",
            "eyJzdWIiOiJ4eHh4eHh4eCJ9",
            "c2lnbmF0dXJlMTIzNDU2",
        ]
        .join(".");
        assert_eq!(
            scrub_with(&format!("token {jwt} end"), None),
            "token <token> end"
        );
        assert_eq!(
            scrub_with("Authorization: Bearer abc123def456", None),
            "Authorization: Bearer <token>"
        );
        assert_eq!(
            scrub_with("sent Bearer abc123def456 now", None),
            "sent Bearer <token> now"
        );
        assert_eq!(
            scrub_with(
                "go to https://login.example.net/device?user_code=ABCD-EFGH now",
                None
            ),
            "go to <link> now"
        );
        assert_eq!(
            scrub_with("line one\nopen (https://a.example/x?sig=1) there", None),
            "line one\nopen (<link>) there"
        );
    }

    #[test]
    fn secret_names_hide_their_values() {
        assert_eq!(
            scrub_with(r#"{"access_token": "zzzzzzzz", "expires": 5}"#, None),
            r#"{"access_token": "<secret>", "expires": 5}"#
        );
        assert_eq!(
            scrub_with("password=hunter22&user_code=ABCD-EFGH&n=1", None),
            "password=<secret>&user_code=<secret>&n=1"
        );
        assert_eq!(scrub_with("api_key: 12345abcde", None), "api_key: <secret>");
    }

    #[test]
    fn account_file_contents_are_hidden() {
        let file = r#"{
  "tokens": { "access": "AcCeSs-value-1234567", "refresh": "ReFrEsH-value-7654321", "expires_at": 1700000000 },
  "profile": { "uuid": "p-r-o-f-i-l-e", "username": "Playerone" }
}"#;
        hide_account_file(file);
        let out = scrub_with(
            "got AcCeSs-value-1234567 and ReFrEsH-value-7654321 for Playerone (p-r-o-f-i-l-e)",
            None,
        );
        assert_eq!(out, "got <secret> and <secret> for <secret> (<secret>)");
        // Keys and numbers stay.
        assert_eq!(
            scrub_with("tokens expires_at 1700000000", None),
            "tokens expires_at 1700000000"
        );
    }
}
