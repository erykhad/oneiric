//! Scrubbing a recording before it is committed: deterministic, and run
//! over each record line's raw JSON text, so the CLI's own key order and
//! spelling survive.
//!
//! Two kinds of replacement, in this order:
//! - Literal secrets known up front (the sample project's folder, the home
//!   folder, the username, real name and host name, the account's email
//!   and organization): replaced, ignoring ASCII case, in every form they
//!   take in JSON text (escaped once, and escaped twice for JSON inside a
//!   JSON string), by fixed placeholders.
//! - Identifiers found by shape (UUIDs, `toolu_`/`msg_`/`req_`/`srvtoolu_`
//!   ids, hex tokens of 12 or more characters such as usage-scope keys and
//!   pipe names, email addresses): each distinct value gets a placeholder of the
//!   same shape, numbered in order of first appearance in the file, so a
//!   session id or tool use id still matches wherever it recurs. Scrubbing
//!   a scrubbed file changes nothing.

use std::collections::HashMap;

/// Placeholder email address for any address found in a recording.
pub const EMAIL: &str = "user@example.com";

/// Prefixes of Anthropic ids replaced by shape (the rest is 20 or more
/// ASCII letters and digits).
const ID_PREFIXES: [&str; 4] = ["srvtoolu_", "toolu_", "msg_", "req_"];

/// String fields whose value is replaced whatever it is: (key, fixed
/// value). `credential_expires_at` (on `result`) is when the login's
/// credential expires.
const SECRET_FIELDS: [(&str, &str); 1] = [("credential_expires_at", "2000-01-01T00:00:00.000Z")];

/// A scrubber for one recording file. Feed it every line of the file, in
/// order.
#[derive(Debug, Default)]
pub struct Scrubber {
    /// (needle as it appears in JSON text, placeholder in the same form),
    /// longest needle first.
    literals: Vec<(String, String)>,
    uuids: HashMap<String, String>,
    ids: HashMap<String, String>,
    hex: HashMap<String, String>,
}

impl Scrubber {
    pub fn new() -> Self {
        Self::default()
    }

    /// Replace `secret` (ignoring ASCII case) with `placeholder` wherever it
    /// appears. Secrets shorter than three characters are ignored, since
    /// they would match too much.
    pub fn literal(&mut self, secret: &str, placeholder: &str) {
        if secret.chars().count() < 3 {
            return;
        }
        let mut forms = vec![(secret.to_owned(), placeholder.to_owned())];
        // Forward slashes too, for a Windows path.
        if secret.contains('\\') {
            forms.push((secret.replace('\\', "/"), placeholder.replace('\\', "/")));
        }
        for (secret, placeholder) in forms {
            let once = (escape(&secret), escape(&placeholder));
            let twice = (escape(&once.0), escape(&once.1));
            let ascii = (escape_ascii(&once.0), escape_ascii(&once.1));
            for pair in [once, twice, ascii] {
                if !self.literals.contains(&pair) {
                    self.literals.push(pair);
                }
            }
        }
        self.literals
            .sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(&b.0)));
    }

    /// Scrub one line of JSON text.
    pub fn line(&mut self, text: &str) -> String {
        let mut text = text.to_owned();
        for (key, value) in SECRET_FIELDS {
            text = replace_field(&text, key, value);
        }
        for (needle, placeholder) in &self.literals {
            text = replace_ignoring_ascii_case(&text, needle, placeholder);
        }
        let text = self.replace_uuids(&text);
        let text = self.replace_ids(&text);
        let text = self.replace_hex(&text);
        replace_emails(&text)
    }

    /// Hex tokens of [`HEX_MIN`] or more characters with at least one
    /// letter, bounded by non-alphanumerics, become digits of the same
    /// length (which this rule leaves alone, so it is idempotent).
    fn replace_hex(&mut self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut copied = 0;
        for (start, end) in hex_tokens(text) {
            let found = text[start..end].to_ascii_lowercase();
            let next = self.hex.len() + 1;
            let width = end - start;
            let placeholder = self
                .hex
                .entry(found)
                .or_insert_with(|| format!("{next:0>width$}"));
            out.push_str(&text[copied..start]);
            out.push_str(placeholder);
            copied = end;
        }
        out.push_str(&text[copied..]);
        out
    }

    fn replace_uuids(&mut self, text: &str) -> String {
        let bytes = text.as_bytes();
        let mut out = String::with_capacity(text.len());
        let mut i = 0;
        let mut copied = 0;
        while i + 36 <= bytes.len() {
            if is_uuid(&bytes[i..i + 36])
                && boundary_before(bytes, i, u8::is_ascii_hexdigit)
                && !bytes.get(i + 36).is_some_and(u8::is_ascii_hexdigit)
            {
                let found = text[i..i + 36].to_ascii_lowercase();
                let next = self.uuids.len() + 1;
                let placeholder = self
                    .uuids
                    .entry(found)
                    .or_insert_with(|| format!("00000000-0000-0000-0000-{next:012}"));
                out.push_str(&text[copied..i]);
                out.push_str(placeholder);
                i += 36;
                copied = i;
            } else {
                i += 1;
            }
        }
        out.push_str(&text[copied..]);
        out
    }

    fn replace_ids(&mut self, text: &str) -> String {
        let bytes = text.as_bytes();
        let mut out = String::with_capacity(text.len());
        let mut i = 0;
        let mut copied = 0;
        while i < bytes.len() {
            let at_boundary = boundary_before(bytes, i, |b| is_word(*b));
            let prefix = ID_PREFIXES
                .iter()
                .find(|prefix| at_boundary && bytes[i..].starts_with(prefix.as_bytes()));
            if let Some(prefix) = prefix {
                let start = i + prefix.len();
                let len = bytes[start..]
                    .iter()
                    .take_while(|b| b.is_ascii_alphanumeric())
                    .count();
                let end = start + len;
                if len >= 20 && !bytes.get(end).is_some_and(|b| *b == b'_') {
                    let found = text[i..end].to_owned();
                    let next = self.ids.len() + 1;
                    let placeholder = self
                        .ids
                        .entry(found)
                        .or_insert_with(|| format!("{prefix}{next:024}"));
                    out.push_str(&text[copied..i]);
                    out.push_str(placeholder);
                    i = end;
                    copied = i;
                    continue;
                }
            }
            i += 1;
        }
        out.push_str(&text[copied..]);
        out
    }
}

/// Replace the value of every `"key":"…"` string field with `value`.
fn replace_field(text: &str, key: &str, value: &str) -> String {
    let opening = format!("\"{key}\":\"");
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(&opening) {
        let start = at + opening.len();
        let bytes = rest.as_bytes();
        let mut end = start;
        while end < bytes.len() && !(bytes[end] == b'"' && !is_escape_letter(bytes, end)) {
            end += 1;
        }
        out.push_str(&rest[..start]);
        out.push_str(value);
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// The shortest hex token [`Scrubber`] replaces.
const HEX_MIN: usize = 12;

/// Byte ranges of the hex tokens [`Scrubber::replace_hex`] replaces.
fn hex_tokens(text: &str) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].is_ascii_alphanumeric() {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_alphanumeric() {
            i += 1;
        }
        // `\bdeadbeef…` in JSON text: the `b` belongs to the escape.
        let start = if is_escape_letter(bytes, start) {
            start + 1
        } else {
            start
        };
        let token = &bytes[start..i];
        if token.len() >= HEX_MIN
            && token.iter().all(u8::is_ascii_hexdigit)
            && token.iter().any(u8::is_ascii_alphabetic)
            && token.iter().any(u8::is_ascii_digit)
        {
            found.push((start, i));
        }
    }
    found
}

/// `text` as it appears inside a JSON string, without the quotes.
fn escape(text: &str) -> String {
    let quoted = serde_json::Value::String(text.to_owned()).to_string();
    quoted[1..quoted.len() - 1].to_owned()
}

/// Like [`escape`] output, with every non-ASCII character as `\uXXXX`.
fn escape_ascii(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_ascii() {
            out.push(c);
        } else {
            let mut units = [0u16; 2];
            for unit in c.encode_utf16(&mut units) {
                out.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    out
}

fn replace_ignoring_ascii_case(text: &str, needle: &str, placeholder: &str) -> String {
    if needle.is_empty() {
        return text.to_owned();
    }
    let lower_text = text.to_ascii_lowercase();
    let lower_needle = needle.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    // ASCII lowercasing keeps byte offsets, so matches in the lowered copy
    // are matches in the original.
    for (at, _) in lower_text.match_indices(&lower_needle) {
        if at < copied {
            continue;
        }
        out.push_str(&text[copied..at]);
        out.push_str(placeholder);
        copied = at + needle.len();
    }
    out.push_str(&text[copied..]);
    out
}

fn is_uuid(bytes: &[u8]) -> bool {
    bytes.iter().enumerate().all(|(i, b)| match i {
        8 | 13 | 18 | 23 => *b == b'-',
        _ => b.is_ascii_hexdigit(),
    })
}

/// Whether the byte at `i` is the letter of a JSON escape (`\n`, `\b`, …):
/// preceded by an odd run of backslashes.
fn is_escape_letter(bytes: &[u8], i: usize) -> bool {
    let run = bytes[..i].iter().rev().take_while(|b| **b == b'\\').count();
    run % 2 == 1
}

/// Whether a token may start at `i`: the byte before it is not `inside`
/// (a byte that would continue the token), or is the letter of a JSON
/// escape, which ends at that letter.
fn boundary_before(bytes: &[u8], i: usize, inside: impl Fn(&u8) -> bool) -> bool {
    i == 0 || !inside(&bytes[i - 1]) || is_escape_letter(bytes, i - 1)
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_local_part(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'%' | b'+' | b'-')
}

fn is_domain(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-')
}

/// Replace every email address with [`EMAIL`].
fn replace_emails(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    for (at, _) in text.match_indices('@') {
        if at < copied {
            continue;
        }
        let mut start = at;
        while start > copied && is_local_part(bytes[start - 1]) {
            start -= 1;
        }
        // `\nname@host` in JSON text: the `n` belongs to the escape.
        while start < at && is_escape_letter(bytes, start) {
            start += 1;
        }
        while start < at && matches!(bytes[start], b'.' | b'-') {
            start += 1;
        }
        let mut end = at + 1;
        while end < bytes.len() && is_domain(bytes[end]) {
            end += 1;
        }
        while end > at + 1 && matches!(bytes[end - 1], b'.' | b'-') {
            end -= 1;
        }
        let domain = &text[at + 1..end];
        let tld_ok = domain.rsplit_once('.').is_some_and(|(host, tld)| {
            !host.is_empty() && tld.len() >= 2 && tld.bytes().all(|b| b.is_ascii_alphabetic())
        });
        if start == at || !tld_ok {
            continue;
        }
        out.push_str(&text[copied..start]);
        out.push_str(EMAIL);
        copied = end;
    }
    out.push_str(&text[copied..]);
    out
}

/// What a scrubbed recording must never contain, whoever recorded it: an
/// email address other than [`EMAIL`], a UUID or an Anthropic id that is
/// not a placeholder, or a named user folder (`C:\Users\<name>`,
/// `/home/<name>`; a placeholder such as `<home>` or `<user>` is fine). Returns a description of each find.
pub fn leaks(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let without_placeholder = text.replace(EMAIL, "");
    if replace_emails(&without_placeholder) != without_placeholder {
        found.push("an email address".to_owned());
    }
    let bytes = text.as_bytes();
    for i in 0..bytes.len().saturating_sub(35) {
        // A UUID is ASCII, so once the bytes match, the slice is on
        // character boundaries.
        if is_uuid(&bytes[i..i + 36]) {
            let candidate = &text[i..i + 36];
            if !candidate.starts_with("00000000-0000-0000-0000-") {
                found.push(format!("a UUID: {candidate}"));
            }
        }
    }
    let lower = text.to_ascii_lowercase();
    for folder in ["\\users", "/users", "/home"] {
        for (at, _) in lower.match_indices(folder) {
            let rest = &text[at + folder.len()..];
            let separators = rest.len() - rest.trim_start_matches(['\\', '/']).len();
            let name: String = rest[separators..]
                .chars()
                .take_while(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '_'))
                .collect();
            if separators > 0 && !name.is_empty() {
                found.push(format!("a user folder: {name}"));
            }
        }
    }
    for (start, end) in hex_tokens(text) {
        found.push(format!("a hex token: {}", &text[start..end]));
    }
    let mut probe = Scrubber::new();
    probe.replace_ids(text);
    for raw in probe.ids.into_keys() {
        let digits = ID_PREFIXES
            .iter()
            .find_map(|prefix| raw.strip_prefix(prefix))
            .unwrap_or_default();
        if !digits.bytes().all(|b| b.is_ascii_digit()) {
            found.push(format!("an id: {raw}"));
        }
    }
    found.sort();
    found.dedup();
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scrubber() -> Scrubber {
        let mut s = Scrubber::new();
        s.literal(r"C:\Users\Ada\AppData\Local\Temp\rec-abc123", "<project>");
        s.literal(r"C:\Users\Ada", "<home>");
        s.literal("Ada", "<user>");
        s.literal("Ada Łukasz", "<real-name>");
        s
    }

    #[test]
    fn paths_are_replaced_in_every_json_form() {
        let mut s = scrubber();
        let line = r#"{"cwd":"C:\\Users\\Ada\\AppData\\Local\\Temp\\rec-abc123","home":"c:/users/ada/x","nested":"{\"p\":\"C:\\\\Users\\\\Ada\\\\y\"}","bash":"/c/Users/Ada/z"}"#;
        assert_eq!(
            s.line(line),
            r#"{"cwd":"<project>","home":"<home>/x","nested":"{\"p\":\"<home>\\\\y\"}","bash":"/c/Users/<user>/z"}"#
        );
    }

    #[test]
    fn a_real_name_is_replaced_raw_or_escaped() {
        let mut s = scrubber();
        assert_eq!(
            s.line(r#"{"a":"Ada Łukasz","b":"Ada \u0141ukasz"}"#),
            r#"{"a":"<real-name>","b":"<real-name>"}"#
        );
    }

    #[test]
    fn uuids_get_stable_placeholders_in_order_of_appearance() {
        let mut s = Scrubber::new();
        let a = "1b4e28ba-2fa1-11d2-883f-0016d3cca427";
        let b = "6F9619FF-8B86-D011-B42D-00C04FC964FF";
        let out = s.line(&format!(
            r#"{{"x":"{b}","y":"{a}","z":"{}"}}"#,
            b.to_lowercase()
        ));
        assert_eq!(
            out,
            r#"{"x":"00000000-0000-0000-0000-000000000001","y":"00000000-0000-0000-0000-000000000002","z":"00000000-0000-0000-0000-000000000001"}"#
        );
        assert_eq!(
            s.line(&format!(r#"{{"again":"{a}"}}"#)),
            r#"{"again":"00000000-0000-0000-0000-000000000002"}"#
        );
    }

    #[test]
    fn anthropic_ids_keep_their_prefix() {
        let mut s = Scrubber::new();
        let out = s.line(
            r#"{"id":"toolu_01ABCdefGHIjklMNOpqrSTU","m":"msg_01XyzXyzXyzXyzXyzXyzXy","r":"req_011CabcabcabcabcabcabcA","t":"toolu_01ABCdefGHIjklMNOpqrSTU","ours":"req_1","word":"my_msg_01XyzXyzXyzXyzXyzXyzXy"}"#,
        );
        assert_eq!(
            out,
            r#"{"id":"toolu_000000000000000000000001","m":"msg_000000000000000000000002","r":"req_000000000000000000000003","t":"toolu_000000000000000000000001","ours":"req_1","word":"my_msg_01XyzXyzXyzXyzXyzXyzXy"}"#
        );
    }

    #[test]
    fn ids_after_an_escape_letter_are_found() {
        let mut s = Scrubber::new();
        assert_eq!(
            s.line(r#"{"t":"a\ntoolu_01ABCdefGHIjklMNOpqrSTU","u":"\b1b4e28ba-2fa1-11d2-883f-0016d3cca427"}"#),
            r#"{"t":"a\ntoolu_000000000000000000000001","u":"\b00000000-0000-0000-0000-000000000001"}"#
        );
    }

    #[test]
    fn emails_are_replaced_but_not_package_names() {
        let mut s = Scrubber::new();
        assert_eq!(
            s.line(r#"{"e":"someone.else+x@mail.example.org","n":"line\nada@corp.io.","pkg":"@anthropic-ai/sdk","v":"x@1.2"}"#),
            r#"{"e":"user@example.com","n":"line\nuser@example.com.","pkg":"@anthropic-ai/sdk","v":"x@1.2"}"#
        );
    }

    #[test]
    fn scrubbing_twice_changes_nothing() {
        let line = r#"{"session_id":"1b4e28ba-2fa1-11d2-883f-0016d3cca427","uuid":"6f9619ff-8b86-d011-b42d-00c04fc964ff","id":"toolu_01ABCdefGHIjklMNOpqrSTU","cwd":"C:\\Users\\Ada\\AppData\\Local\\Temp\\rec-abc123","email":"ada@corp.io"}"#;
        let once = scrubber().line(line);
        assert_eq!(Scrubber::new().line(&once), once);
        assert!(leaks(&once).is_empty(), "{:?}", leaks(&once));
        // Two UUIDs (each also ending in a hex token), the id, the email
        // and the user folder.
        assert_eq!(leaks(line).len(), 7, "{:?}", leaks(line));
        assert!(leaks(r#"{"p":"/c/Users/<user>/x","q":"/home/<user>"}"#).is_empty());
        assert_eq!(leaks(r#"{"p":"/home/ada/x"}"#), ["a user folder: ada"]);
        assert_eq!(
            leaks(r#"{"p":"C:\\Users\\Ada\\x"}"#),
            ["a user folder: Ada"]
        );
    }

    #[test]
    fn long_hex_tokens_become_digits_of_the_same_length() {
        let mut s = Scrubber::new();
        assert_eq!(
            s.line(r#"{"others":{"264d05e766ec":{}},"pipe":"cc-msg-e4736175dd58ac0e6733a63ff1380424","again":"264D05E766EC","short":"abc123","word":"deadbeefcafe","n":"123456789012"}"#),
            r#"{"others":{"000000000001":{}},"pipe":"cc-msg-00000000000000000000000000000002","again":"000000000001","short":"abc123","word":"deadbeefcafe","n":"123456789012"}"#
        );
        assert!(leaks(&s.line(r#"{"k":"264d05e766ec"}"#)).is_empty());
        // After an escaped backslash, a token starts; after an escape
        // letter that is itself hex (`\b`), it starts one later.
        assert_eq!(
            s.line(r#"{"p":"Temp\\b756806cc543ad04\\x","q":"\bdeadbeef12345"}"#),
            r#"{"p":"Temp\\0000000000000003\\x","q":"\b0000000000004"}"#
        );
        assert_eq!(
            leaks(r#"{"k":"264d05e766ec"}"#),
            ["a hex token: 264d05e766ec"]
        );
    }

    #[test]
    fn leaks_reads_text_with_multibyte_characters() {
        let text = r#"{"dash":"a — b — c — d — e — f — g — h — i — j — k — l — m"}"#;
        assert!(leaks(text).is_empty());
    }

    #[test]
    fn secret_fields_get_a_fixed_value() {
        let mut s = Scrubber::new();
        assert_eq!(
            s.line(r#"{"credential_expires_at":"2026-12-25T05:41:06.295Z","x":"credential_expires_at"}"#),
            r#"{"credential_expires_at":"2000-01-01T00:00:00.000Z","x":"credential_expires_at"}"#
        );
    }

    #[test]
    fn short_secrets_are_ignored() {
        let mut s = Scrubber::new();
        s.literal("ab", "<x>");
        assert_eq!(s.line(r#"{"tab":"ab"}"#), r#"{"tab":"ab"}"#);
    }
}
