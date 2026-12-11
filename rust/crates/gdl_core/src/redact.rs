//! Credential redaction for display, logs, persistence and exports.
//!
//! Port of the redaction helpers in `gallery_dl_app/core.py`. Every regular
//! expression mirrors the Python original and runs in the same order, so the
//! output is byte-for-byte identical (verified by `tests/redact_parity.rs`,
//! whose fixtures are generated from the Python implementation).
//!
//! The patterns need backreferences and look-around, so they use
//! `fancy-regex`. Should the matcher ever fail (for example by hitting its
//! backtracking limit) the functions fail closed and return [`REDACTED`]
//! instead of the unredacted text.

use std::sync::LazyLock;

use fancy_regex::{Captures, Regex};

use crate::command::GALLERY_DL_SHORT_ZERO_VALUE_CHARS;

pub const REDACTED: &str = "***REDACTED***";
pub const MAX_LOG_LINE_CHARS: usize = 16 * 1024;

/// Flags whose value is always secret.
pub const SECRET_VALUE_FLAGS: &[&str] = &[
    "-p",
    "--password",
    "-u",
    "--username",
    "-C",
    "--client-secret",
    "--refresh-token",
    "--access-token",
    "--api-key",
    "--cookies",
];

pub const SECRET_OPTION_KEYS: &[&str] = &[
    "password",
    "username",
    "client-secret",
    "client_secret",
    "refresh-token",
    "refresh_token",
    "access-token",
    "access_token",
    "api-key",
    "api_key",
    "x-api-key",
    "x_api_key",
    "authorization",
    "proxy-authorization",
    "cookie",
    "cookies",
    "token",
    "secret",
];

/// Authentication fields owned by the composer and account-profile flows.
pub const MANAGED_AUTH_KEYS: &[&str] = &[
    "cookies",
    "cookies-update",
    "username",
    "password",
    "api-key",
    "api-secret",
    "refresh-token",
    "access-token",
    "access-token-secret",
    "client-id",
    "client-secret",
];

pub const SENSITIVE_HEADER_NAMES: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "cookie",
    "set-cookie",
    "x-api-key",
];

const OAUTH_LINE_OMITTED: &str = "[OAuth output line omitted]";

/// Recognize config keys that carry authentication material.
///
/// Suffix matching catches user-defined names such as `oauth-token` while
/// avoiding broad substring matches such as `tokenizer` or `parent-session`.
pub fn is_sensitive_option_key(key: &str) -> bool {
    let normalized = key.trim().to_lowercase().replace('_', "-");
    if normalized.is_empty() {
        return false;
    }
    const EXTRA: &[&str] = &[
        "access-key",
        "credential",
        "credentials",
        "jwt",
        "private-key",
        "secret-key",
        "session",
        "session-id",
        "sessionid",
        "sid",
        "sig",
        "signature",
        "ticket",
    ];
    let exact = MANAGED_AUTH_KEYS
        .iter()
        .map(|name| (*name).to_owned())
        .chain(SECRET_OPTION_KEYS.iter().map(|name| name.replace('_', "-")))
        .chain(EXTRA.iter().map(|name| (*name).to_owned()))
        .any(|name| normalized == name || normalized.ends_with(&format!(".{name}")));
    if exact {
        return true;
    }
    [
        "credential",
        "credentials",
        "password",
        "secret",
        "signature",
        "token",
    ]
    .iter()
    .any(|name| {
        normalized.ends_with(&format!("-{name}")) || normalized.ends_with(&format!(".{name}"))
    })
}

// ---------------------------------------------------------------------------
// Regex helpers

fn compile(pattern: &str) -> Regex {
    // The patterns are constants covered by the test-suite; failing to compile
    // one is a programming error.
    #[allow(clippy::expect_used)]
    Regex::new(pattern).expect("built-in redaction pattern must compile")
}

fn group<'a>(caps: &Captures<'a, str>, name: &str) -> &'a str {
    caps.name(name).map_or("", |m| m.as_str())
}

fn nth<'a>(caps: &Captures<'a, str>, index: usize) -> &'a str {
    caps.get(index).map_or("", |m| m.as_str())
}

/// Python `re.sub` with a callable. Fails closed on matcher errors.
fn sub(re: &Regex, text: &str, mut replace: impl FnMut(&Captures<'_, str>) -> String) -> String {
    match re.try_replacen(text, 0, |caps: &Captures<'_, str>| replace(caps)) {
        Ok(value) => value.into_owned(),
        Err(_) => REDACTED.to_owned(),
    }
}

/// Python's `$` without MULTILINE: end of text or before a final newline.
const END: &str = r"(?=\n?\z)";

fn option_flags() -> String {
    format!(r"(?:(?i:--option)|-[{GALLERY_DL_SHORT_ZERO_VALUE_CHARS}]*o)")
}

fn short_flags() -> String {
    format!(r"-[{GALLERY_DL_SHORT_ZERO_VALUE_CHARS}]*[puC]")
}

fn long_flags() -> String {
    SECRET_VALUE_FLAGS
        .iter()
        .filter(|flag| flag.starts_with("--"))
        .map(|flag| fancy_regex::escape(flag).into_owned())
        .collect::<Vec<_>>()
        .join("|")
}

fn header_names() -> String {
    SENSITIVE_HEADER_NAMES
        .iter()
        .map(|name| fancy_regex::escape(name).into_owned())
        .collect::<Vec<_>>()
        .join("|")
}

const OPTION_KEY: &str = r"[A-Za-z][A-Za-z0-9_.-]*";
const QUOTED_VALUE: &str = r#"(?:"(?:\\.|[^"\r\n])*"|'(?:\\.|[^'\r\n])*')"#;
const UNCLOSED_QUOTES: [&str; 2] = [r#""[^"\r\n]*"#, r"'[^'\r\n]*"];

// ---------------------------------------------------------------------------
// URL credentials

static URL_USERINFO: LazyLock<Regex> =
    LazyLock::new(|| compile(r"(?i)([a-z][a-z0-9+.-]*://)[^\s/@]+@"));
static URL_QUERY: LazyLock<Regex> = LazyLock::new(|| compile(r"([?&#])([^=&#\s]+)=([^&#\s]*)"));
static NON_ALNUM_RUN: LazyLock<Regex> = LazyLock::new(|| compile(r"[^a-z0-9]+"));

/// Python `urllib.parse.unquote_plus` (UTF-8, invalid sequences replaced).
fn unquote_plus(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
                match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                    Some(byte) => {
                        out.push(byte);
                        i += 3;
                    }
                    None => {
                        out.push(b'%');
                        i += 1;
                    }
                }
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn is_sensitive_query_key(key: &str) -> bool {
    let decoded = unquote_plus(key).trim().to_lowercase();
    let canonical = sub(&NON_ALNUM_RUN, &decoded, |_| "-".to_owned());
    let canonical = canonical.trim_matches('-');
    let compact = canonical.replace('-', "");
    const EXACT: &[&str] = &[
        "access-key",
        "apikey",
        "api-key",
        "auth",
        "authorization",
        "bearer",
        "client-secret",
        "cookie",
        "cookies",
        "credential",
        "credentials",
        "jwt",
        "key",
        "password",
        "passwd",
        "private-key",
        "proxy-authorization",
        "refresh-token",
        "secret",
        "secret-key",
        "session",
        "sessionid",
        "session-id",
        "sid",
        "sig",
        "signature",
        "ticket",
        "token",
        "username",
    ];
    if EXACT.contains(&canonical) || compact == "apikey" || compact == "sessionid" {
        return true;
    }
    [
        "-credential",
        "-credentials",
        "-password",
        "-secret",
        "-signature",
        "-token",
    ]
    .iter()
    .any(|suffix| canonical.ends_with(suffix))
}

/// Mask URL user-info and secret query/fragment values without changing other text.
pub fn redact_url_credentials(value: &str) -> String {
    let value = sub(&URL_USERINFO, value, |caps| {
        format!("{}{REDACTED}@", nth(caps, 1))
    });
    sub(&URL_QUERY, &value, |caps| {
        let key = nth(caps, 2);
        let query_value = if is_sensitive_query_key(key) {
            REDACTED
        } else {
            nth(caps, 3)
        };
        format!("{}{key}={query_value}", nth(caps, 1))
    })
}

fn redact_key_value(pair: &str) -> String {
    match pair.split_once('=') {
        Some((key, _)) if is_sensitive_option_key(key) => format!("{key}={REDACTED}"),
        _ => redact_url_credentials(pair),
    }
}

// ---------------------------------------------------------------------------
// argv

static COMPACT_SHORT: LazyLock<Regex> = LazyLock::new(|| {
    compile(&format!(
        r"\A(-[{GALLERY_DL_SHORT_ZERO_VALUE_CHARS}]*)([puCo])(.*)\z"
    ))
});

fn is_secret_value_flag(flag: &str) -> bool {
    SECRET_VALUE_FLAGS.contains(&flag)
}

/// Return a DISPLAY-ONLY copy of argv with credentials masked.
///
/// The argv handed to the subprocess must never be altered; this always
/// builds a new vector.
pub fn redact_sensitive_argv(argv: &[String]) -> Vec<String> {
    let mut out = argv.to_vec();
    let mut i = 0;
    while i < out.len() {
        let token = out[i].clone();
        let low = token.to_lowercase();

        if let Ok(Some(caps)) = COMPACT_SHORT.captures(token.as_str()) {
            let (prefix, flag, attached) = (nth(&caps, 1), nth(&caps, 2), nth(&caps, 3));
            if !attached.is_empty() {
                let value = if flag == "o" {
                    redact_key_value(attached)
                } else {
                    REDACTED.to_owned()
                };
                out[i] = format!("{prefix}{flag}{value}");
                i += 1;
            } else {
                if i + 1 < out.len() {
                    out[i + 1] = if flag == "o" {
                        redact_key_value(&out[i + 1])
                    } else {
                        REDACTED.to_owned()
                    };
                }
                i += 2;
            }
            continue;
        }

        if low.starts_with("--option=") {
            if let Some((prefix, pair)) = token.split_once('=') {
                out[i] = format!("{prefix}={}", redact_key_value(pair));
            }
            i += 1;
            continue;
        }

        if token.starts_with("-o") && !token.starts_with("--") && token.chars().count() > 2 {
            out[i] = format!("-o{}", redact_key_value(&token[2..]));
            i += 1;
            continue;
        }

        if low.starts_with("--")
            && let Some((flag, _)) = token.split_once('=')
            && is_secret_value_flag(&flag.to_lowercase())
        {
            out[i] = format!("{flag}={REDACTED}");
            i += 1;
            continue;
        }

        if is_secret_value_flag(&token) || is_secret_value_flag(&low) {
            if i + 1 < out.len() {
                out[i + 1] = REDACTED.to_owned();
            }
            i += 2;
            continue;
        }

        let attached_flag = ["-p", "-u", "-C"]
            .into_iter()
            .find(|flag| token.starts_with(flag) && token.len() > flag.len());
        if let Some(flag) = attached_flag {
            out[i] = format!("{flag}{REDACTED}");
            i += 1;
            continue;
        }

        if (low == "-o" || low == "--option") && i + 1 < out.len() {
            out[i + 1] = redact_key_value(&out[i + 1]);
            i += 2;
            continue;
        }

        if let Some((head, _)) = token.split_once(':')
            && SENSITIVE_HEADER_NAMES.contains(&head.trim().to_lowercase().as_str())
        {
            out[i] = format!("{head}: {REDACTED}");
        }

        out[i] = redact_url_credentials(&out[i]);
        i += 1;
    }
    out.iter()
        .map(|token| redact_sensitive_text(token))
        .collect()
}

// ---------------------------------------------------------------------------
// Free text

type Replace = fn(&Captures<'_, str>) -> String;
type Rule = (Regex, Replace);

fn quoted_option(caps: &Captures<'_, str>) -> String {
    if !is_sensitive_option_key(group(caps, "key")) {
        return nth(caps, 0).to_owned();
    }
    let quote = group(caps, "quote");
    format!(
        "{}{quote}{}={REDACTED}{quote}",
        group(caps, "prefix"),
        group(caps, "key")
    )
}

fn attached_quoted_option(caps: &Captures<'_, str>) -> String {
    if !is_sensitive_option_key(group(caps, "key")) {
        return nth(caps, 0).to_owned();
    }
    format!(
        "{}{}={REDACTED}{}",
        group(caps, "prefix"),
        group(caps, "key"),
        group(caps, "quote")
    )
}

fn option_quoted_assignment(caps: &Captures<'_, str>) -> String {
    if !is_sensitive_option_key(group(caps, "key")) {
        return nth(caps, 0).to_owned();
    }
    let quote = group(caps, "quote");
    format!(
        "{}{}={quote}{REDACTED}{quote}",
        group(caps, "prefix"),
        group(caps, "key")
    )
}

fn quoted_field(caps: &Captures<'_, str>) -> String {
    if !is_sensitive_option_key(group(caps, "key")) {
        return nth(caps, 0).to_owned();
    }
    let key_quote = group(caps, "key_quote");
    let value_quote = group(caps, "value_quote");
    format!(
        "{key_quote}{}{key_quote}{}{value_quote}{REDACTED}{value_quote}",
        group(caps, "key"),
        group(caps, "separator")
    )
}

fn assignment(caps: &Captures<'_, str>) -> String {
    if !is_sensitive_option_key(group(caps, "key")) {
        return nth(caps, 0).to_owned();
    }
    let quote = group(caps, "quote");
    format!(
        "{}{}{quote}{REDACTED}{quote}",
        group(caps, "key"),
        group(caps, "separator")
    )
}

fn option_pair(caps: &Captures<'_, str>) -> String {
    if !is_sensitive_option_key(group(caps, "key")) {
        return nth(caps, 0).to_owned();
    }
    format!(
        "{}{}{}={REDACTED}",
        nth(caps, 1),
        group(caps, "option_separator"),
        group(caps, "key")
    )
}

fn wrapped_option_pair(caps: &Captures<'_, str>) -> String {
    if !is_sensitive_option_key(group(caps, "key")) {
        return nth(caps, 0).to_owned();
    }
    let quote = group(caps, "quote");
    format!(
        "{}{}{quote}{}={REDACTED}{quote}",
        nth(caps, 1),
        group(caps, "wrapped_separator"),
        group(caps, "key")
    )
}

fn flag_equals_redacted(caps: &Captures<'_, str>) -> String {
    format!("{}={REDACTED}", nth(caps, 1))
}

fn flag_redacted(caps: &Captures<'_, str>) -> String {
    format!("{}{REDACTED}", nth(caps, 1))
}

static TEXT_RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    let of = option_flags();
    let sf = short_flags();
    let lf = long_flags();
    let hn = header_names();
    let ok = OPTION_KEY;
    let qv = QUOTED_VALUE;
    let body = |q: &str| format!(r"(?:\\.|(?!(?P={q}))[^\\\r\n])*");
    let b_quote = body("quote");
    let b_value_quote = body("value_quote");
    let redacted_lit = fancy_regex::escape(REDACTED).into_owned();

    let mut rules: Vec<(String, Replace)> = vec![
        (
            format!(
                r#"(?P<prefix>(?:["']{of}["']\s*,\s*|(?<!\S){of}(?:=|\s+)?))(?P<quote>["'])(?P<key>{ok})={b_quote}(?P=quote)"#
            ),
            quoted_option,
        ),
        (
            format!(r#"(?P<prefix>(?P<quote>["']){of})(?P<key>{ok})={b_quote}(?P=quote)"#),
            attached_quoted_option,
        ),
        (
            format!(
                r#"(?P<prefix>(?<!\S){of}(?:=|\s+)?)(?P<key>{ok})=(?P<quote>["']){b_quote}(?P=quote)"#
            ),
            option_quoted_assignment,
        ),
        (
            format!(
                r#"(?P<prefix>(?<!\S){of}(?:=|\s+)?)(?P<quote>["'])(?P<key>{ok})={b_quote}{END}"#
            ),
            quoted_option,
        ),
        (
            format!(
                r#"(?P<key_quote>["'])(?P<key>{ok})(?P=key_quote)(?P<separator>\s*:\s*)(?P<value_quote>["']){b_value_quote}(?P=value_quote)"#
            ),
            quoted_field,
        ),
        (
            format!(
                r#"(?<![?&#A-Za-z0-9_.-])(?P<key>{ok})(?P<separator>\s*=\s*)(?P<quote>["']){b_quote}(?P=quote)"#
            ),
            assignment,
        ),
        (
            format!(
                r#"(?<![?&#A-Za-z0-9_.-])(?P<key>{ok})(?P<separator>\s*=\s*)(?P<value>[^\s,;}}\]&"']+)"#
            ),
            assignment,
        ),
        (
            format!(
                r#"(?<![A-Za-z0-9_.-])(?P<key>{ok})(?P<separator>\s*:\s*)(?P<value>[^\s,;}}\]]+)"#
            ),
            assignment,
        ),
        (
            format!(
                r#"(?P<flag_quote>["'])(?P<flag>(?i:{lf})|{sf})(?P=flag_quote)(?P<separator>\s*,\s*)(?P<value_quote>["'])[^"'\r\n]*(?P=value_quote)"#
            ),
            |caps| {
                let fq = group(caps, "flag_quote");
                let vq = group(caps, "value_quote");
                format!(
                    "{fq}{}{fq}{}{vq}{REDACTED}{vq}",
                    group(caps, "flag"),
                    group(caps, "separator")
                )
            },
        ),
        (
            format!(r#"(?i)(?P<quote>["'])(?P<flag>{lf})=[^"'\r\n]*(?P=quote)"#),
            |caps| {
                let q = group(caps, "quote");
                format!("{q}{}={REDACTED}{q}", group(caps, "flag"))
            },
        ),
        (
            format!(r#"(?P<quote>["'])(?P<flag>{sf})(?:=)?[^"'\r\n]+(?P=quote)"#),
            |caps| {
                let q = group(caps, "quote");
                format!("{q}{}{REDACTED}{q}", group(caps, "flag"))
            },
        ),
        (
            format!(r"(?i)(?<!\S)({lf})(?:=|\s+)({qv})"),
            flag_equals_redacted,
        ),
        (format!(r"(?<!\S)({sf})(?:=|\s+)?({qv})"), flag_redacted),
        (
            format!(r"(?<!\S)({of})(?P<option_separator>=|\s+|(?=[A-Za-z]))(?P<key>{ok})=({qv})"),
            option_pair,
        ),
        (
            format!(
                r#"(?<!\S)({of})(?P<wrapped_separator>=|\s+)(?P<quote>["'])(?P<key>{ok})=[^\r\n]*?(?P=quote)"#
            ),
            wrapped_option_pair,
        ),
    ];
    for unclosed in UNCLOSED_QUOTES {
        rules.push((
            format!(r"(?i)(?<!\S)({lf})(?:=|\s+){unclosed}{END}"),
            flag_equals_redacted,
        ));
        rules.push((
            format!(r"(?<!\S)({sf})(?:=|\s+)?{unclosed}{END}"),
            flag_redacted,
        ));
        rules.push((
            format!(
                r"(?<!\S)({of})(?P<option_separator>=|\s+|(?=[A-Za-z]))(?P<key>{ok})={unclosed}{END}"
            ),
            option_pair,
        ));
    }
    rules.extend([
        (
            format!(r"(?i)(?<!\S)({lf})(?:=|\s+)([^\s]+)"),
            flag_equals_redacted as Replace,
        ),
        (format!(r"(?<!\S)({sf})(?:=|\s+)?[^\s]+"), flag_redacted),
        (
            format!(r"(?<!\S)({of})(?P<option_separator>=|\s+|(?=[A-Za-z]))(?P<key>{ok})=[^\s]+"),
            option_pair,
        ),
        (
            format!(r#"(?i)(?P<quote>["'])(?P<name>{hn})\s*:\s*{b_quote}(?P=quote)"#),
            |caps| {
                let q = group(caps, "quote");
                format!("{q}{}: {REDACTED}{q}", group(caps, "name"))
            },
        ),
        (
            format!(
                r#"(?i)(?P<key_quote>["'])(?P<name>{hn})(?P=key_quote)\s*:\s*(?P<value_quote>["']){b_value_quote}(?P=value_quote)"#
            ),
            |caps| {
                let kq = group(caps, "key_quote");
                let vq = group(caps, "value_quote");
                format!("{kq}{}{kq}: {vq}{REDACTED}{vq}", group(caps, "name"))
            },
        ),
        (
            format!(r"(?i)(--header(?P<separator>=|\s+))(?P<name>{hn})\s*:\s*[^\s]+"),
            |caps| {
                format!(
                    "--header{}\"{}: {REDACTED}\"",
                    group(caps, "separator"),
                    group(caps, "name")
                )
            },
        ),
        (
            format!(
                r"(?i)(?P<prefix>(?:^|[\s\[>])(?P<name>{hn})\s*:\s*)(?!{redacted_lit})[^\r\n]+"
            ),
            |caps| format!("{}{REDACTED}", group(caps, "prefix")),
        ),
    ]);
    rules
        .into_iter()
        .map(|(pattern, replace)| (compile(&pattern), replace))
        .collect()
});

/// Redact secrets from an arbitrary log/report line without reformatting it.
pub fn redact_sensitive_text(text: &str) -> String {
    let mut value = redact_url_credentials(text);
    for (re, replace) in TEXT_RULES.iter() {
        value = sub(re, &value, *replace);
    }
    value
}

// ---------------------------------------------------------------------------
// OAuth helper output

static OAUTH_BLOCK: LazyLock<Regex> = LazyLock::new(|| {
    compile(
        r"(?is)(Your\s+[^\r\n]*(?:token|secret|key)[^\r\n]*\r?\n\s*\r?\n)(.*?)(?=\r?\n\s*\r?\n|\n?\z)",
    )
});
static TOKEN_HEADING: LazyLock<Regex> =
    LazyLock::new(|| compile(r"(?i)\A\s*Your\s+.*(?:token|secret|key).*\b(?:is|are)\s*(?=\n?\z)"));
static INPUT_PROMPT: LazyLock<Regex> = LazyLock::new(|| {
    compile(r"(?i)\A\s*(?:code|pin|verifier|verification code|authorization code)\s*:\s*\z")
});

/// Mask OAuth helper tokens that gallery-dl prints as unlabeled value lines.
pub fn redact_oauth_output(text: &str) -> String {
    let value = redact_sensitive_text(text);
    sub(&OAUTH_BLOCK, &value, |caps| {
        format!("{}{REDACTED}", nth(caps, 1))
    })
}

/// Streams OAuth helper output while never showing issued tokens.
///
/// Complete lines are processed so a value split between reads can never
/// appear before its label has been classified. The no-newline input prompt
/// is the sole fragment released early.
#[derive(Debug, Default)]
pub struct OAuthOutputRedactor {
    pending: String,
    redacting_values: bool,
    masked_value: bool,
    discarding_line: bool,
}

impl OAuthOutputRedactor {
    pub fn new() -> Self {
        Self::default()
    }

    fn line(&mut self, line: &str) -> String {
        let content = line.trim_end_matches(['\r', '\n']);
        let ending = &line[content.len()..];
        if matches!(TOKEN_HEADING.is_match(content), Ok(true)) {
            self.redacting_values = true;
            self.masked_value = false;
            return format!("{}{ending}", redact_sensitive_text(content));
        }
        if self.redacting_values {
            if content.trim().is_empty() {
                if self.masked_value {
                    self.redacting_values = false;
                }
                return ending.to_owned();
            }
            self.masked_value = true;
            return format!("{REDACTED}{ending}");
        }
        format!("{}{ending}", redact_sensitive_text(content))
    }

    pub fn feed(&mut self, chunk: &str) -> String {
        self.pending.push_str(chunk);
        let mut output = String::new();
        while let Some(pos) = self.pending.find('\n') {
            let line: String = self.pending.drain(..=pos).collect();
            if self.discarding_line {
                self.discarding_line = false;
                output.push_str(OAUTH_LINE_OMITTED);
                output.push('\n');
            } else {
                output.push_str(&self.line(&line));
            }
        }
        if matches!(INPUT_PROMPT.is_match(&self.pending), Ok(true)) {
            output.push_str(&redact_sensitive_text(&self.pending));
            self.pending.clear();
        } else if self.pending.chars().count() > MAX_LOG_LINE_CHARS {
            self.pending.clear();
            self.discarding_line = true;
        }
        output
    }

    pub fn finish(&mut self) -> String {
        if self.discarding_line {
            self.pending.clear();
            self.discarding_line = false;
            return OAUTH_LINE_OMITTED.to_owned();
        }
        let pending = std::mem::take(&mut self.pending);
        if pending.is_empty() {
            String::new()
        } else {
            self.line(&pending)
        }
    }
}

/// Python `str.splitlines()` (without keepends).
pub fn python_splitlines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        let is_break = matches!(
            ch,
            '\n' | '\r'
                | '\u{0b}'
                | '\u{0c}'
                | '\u{1c}'
                | '\u{1d}'
                | '\u{1e}'
                | '\u{85}'
                | '\u{2028}'
                | '\u{2029}'
        );
        if !is_break {
            continue;
        }
        lines.push(&text[start..index]);
        let mut next = index + ch.len_utf8();
        if ch == '\r'
            && let Some(&(_, '\n')) = chars.peek()
        {
            chars.next();
            next += 1;
        }
        start = next;
    }
    if start < text.len() {
        lines.push(&text[start..]);
    }
    lines
}

/// Redact every persisted queue line while retaining its text structure.
pub fn redact_sensitive_database_text(text: &str) -> String {
    python_splitlines(text)
        .into_iter()
        .map(redact_sensitive_text)
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn recognizes_suffix_secrets_without_false_positive() {
        assert!(is_sensitive_option_key("extractor.api_key"));
        assert!(is_sensitive_option_key("oauth-token"));
        assert!(!is_sensitive_option_key("username_display"));
        assert!(!is_sensitive_option_key("tokenizer"));
        assert!(!is_sensitive_option_key("parent-session"));
        assert!(!is_sensitive_option_key(""));
    }

    #[test]
    fn masks_flags_and_query_parameters() {
        let x = redact_sensitive_text("--password secret https://x/?access_token=abc&item=1");
        assert_eq!(
            x,
            "--password=***REDACTED*** https://x/?access_token=***REDACTED***&item=1"
        );
    }

    #[test]
    fn quoted_password_with_spaces_is_fully_masked() {
        let x = redact_sensitive_text("--password \"top secret value\" URL");
        assert!(!x.contains("secret value"));
        assert!(x.ends_with(" URL"));
    }

    #[test]
    fn argv_redaction_does_not_mutate_input() {
        let a = argv(&["--password", "secret"]);
        let b = redact_sensitive_argv(&a);
        assert_eq!(a[1], "secret");
        assert_eq!(b[1], REDACTED);
    }

    #[test]
    fn bundled_short_flags_are_masked() {
        assert_eq!(
            redact_sensitive_argv(&argv(&["-vp", "secret", "URL"])),
            argv(&["-vp", REDACTED, "URL"])
        );
        assert_eq!(
            redact_sensitive_argv(&argv(&["-opassword=x"])),
            argv(&["-opassword=***REDACTED***"])
        );
    }

    #[test]
    fn url_keeps_safe_parameters() {
        assert_eq!(
            redact_url_credentials("https://u:p@x/?item=1&token=x&X-Amz-Signature=s"),
            "https://***REDACTED***@x/?item=1&token=***REDACTED***&X-Amz-Signature=***REDACTED***"
        );
        assert_eq!(
            redact_url_credentials("https://x/?tokenizer=a"),
            "https://x/?tokenizer=a"
        );
    }

    #[test]
    fn header_keeps_following_arguments() {
        assert_eq!(
            redact_sensitive_text("--header \"Authorization: Bearer x\" https://site/a"),
            "--header \"Authorization: ***REDACTED***\" https://site/a"
        );
    }

    #[test]
    fn database_preserves_lines() {
        assert_eq!(
            redact_sensitive_database_text("# Project\npassword=x"),
            "# Project\npassword=***REDACTED***"
        );
        assert_eq!(python_splitlines("a\r\nb\rc\n"), vec!["a", "b", "c"]);
    }

    #[test]
    fn oauth_stream_masks_values() {
        let mut r = OAuthOutputRedactor::new();
        let mut out = r.feed("Your access token is\n\nsens");
        out += &r.feed("itive\n\nNext line\n");
        out += &r.finish();
        assert!(!out.contains("sensitive"));
        assert!(out.contains(REDACTED));
        assert!(out.contains("Next line"));
    }

    #[test]
    fn oauth_overlong_line_is_discarded() {
        let mut r = OAuthOutputRedactor::new();
        let out = r.feed(&"x".repeat(MAX_LOG_LINE_CHARS + 1));
        assert!(out.is_empty());
        assert_eq!(r.feed("tail\n"), "[OAuth output line omitted]\n");
    }

    #[test]
    fn unquote_plus_matches_python() {
        assert_eq!(unquote_plus("api%5Fkey"), "api_key");
        assert_eq!(unquote_plus("a+b"), "a b");
        assert_eq!(unquote_plus("bad%zz%"), "bad%zz%");
    }
}
