//! Shared value/policy helpers ported from `gallery_dl_app/core.py`.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::{is_gallery_dl_invocation, split_command};

pub fn is_false_value(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "0" | "false" | "no" | "n" | "off" | "disabled"
    )
}

pub fn safe_bool(value: Option<&str>, default: bool) -> bool {
    match value.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        Some("1" | "true" | "yes" | "y" | "on" | "enabled") => true,
        Some("0" | "false" | "no" | "n" | "off" | "disabled" | "") => false,
        _ => default,
    }
}

pub fn safe_int(
    value: Option<&str>,
    default: i64,
    minimum: Option<i64>,
    maximum: Option<i64>,
) -> i64 {
    value
        .and_then(parse_python_integer)
        .unwrap_or(default)
        .max(minimum.unwrap_or(i64::MIN))
        .min(maximum.unwrap_or(i64::MAX))
}

fn parse_python_integer(text: &str) -> Option<i64> {
    let value = text.trim();
    let (negative, digits) = if let Some(rest) = value.strip_prefix('-') {
        (true, rest)
    } else {
        (false, value.strip_prefix('+').unwrap_or(value))
    };
    if digits.is_empty()
        || digits.starts_with('_')
        || digits.ends_with('_')
        || digits.contains("__")
    {
        return None;
    }
    if !digits.chars().all(|ch| ch.is_ascii_digit() || ch == '_') {
        return None;
    }
    let magnitude = digits
        .chars()
        .filter(|ch| *ch != '_')
        .fold(0_i128, |acc, ch| {
            acc.saturating_mul(10)
                .saturating_add(i128::from(ch as u8 - b'0'))
        });
    let signed = if negative {
        magnitude.saturating_neg()
    } else {
        magnitude
    };
    Some(signed.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64)
}

pub fn normalize_process_return_code(value: i64, default: i32) -> i32 {
    if value > i32::MAX as i64 {
        value as u32 as i32
    } else {
        i32::try_from(value).unwrap_or(default)
    }
}

pub fn safe_filename(name: &str) -> String {
    let mut s = String::with_capacity(name.len());
    let mut invalid = false;
    for c in name.trim().chars() {
        if c <= '\u{1f}' || ['<', '>', ':', '"', '/', '\\', '|', '?', '*'].contains(&c) {
            if !invalid {
                s.push('_');
                invalid = true;
            }
        } else {
            s.push(c);
            invalid = false;
        }
    }
    s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    s = s.trim_matches([' ', '.']).chars().take(120).collect();
    s = s.trim_end_matches([' ', '.']).to_owned();
    if s.is_empty() {
        s = "untagged".to_owned();
    }
    let stem = s.split('.').next().unwrap_or("").to_ascii_uppercase();
    if [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ]
    .contains(&stem.as_str())
    {
        s.insert(0, '_');
    }
    s
}

/// One service's rate policy, shaped like the Python `dict[str, int]`.
pub type ServicePolicy = BTreeMap<String, i64>;

fn json_int(value: Option<&Value>) -> i64 {
    match value {
        Some(Value::Number(number)) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|float| float as i64))
            .unwrap_or(0),
        Some(Value::String(text)) => text.trim().parse::<i64>().unwrap_or(0),
        Some(Value::Bool(flag)) => i64::from(*flag),
        _ => 0,
    }
}

fn clamp(value: i64, minimum: i64, maximum: i64) -> i64 {
    value.max(minimum).min(maximum)
}

/// Validate persisted per-service policies, discarding malformed entries.
pub fn sanitize_service_policy(data: &Value) -> BTreeMap<String, ServicePolicy> {
    let Some(object) = data.as_object() else {
        return BTreeMap::new();
    };
    let mut cleaned = BTreeMap::new();
    for (key, value) in object {
        let service = key.trim().to_lowercase();
        let Some(policy) = value.as_object() else {
            continue;
        };
        if service.is_empty() {
            continue;
        }
        let mut sanitized = ServicePolicy::new();
        sanitized.insert(
            "workers".to_owned(),
            clamp(json_int(policy.get("workers")), 0, 32),
        );
        sanitized.insert(
            "retries".to_owned(),
            clamp(json_int(policy.get("retries")), 0, 20),
        );
        sanitized.insert(
            "delay".to_owned(),
            clamp(json_int(policy.get("delay")), 0, 3600),
        );
        cleaned.insert(service, sanitized);
    }
    cleaned
}

/// Reject non-finite numeric literals, including inside nested containers.
pub fn validate_finite_numbers(value: &Value) -> Result<&Value, String> {
    match value {
        Value::Number(number) => {
            let representation = number.to_string();
            if representation.contains(['.', 'e', 'E'])
                && representation
                    .parse::<f64>()
                    .is_ok_and(|float| !float.is_finite())
            {
                return Err("Numeric values must be finite".to_owned());
            }
        }
        Value::Object(object) => {
            for item in object.values() {
                validate_finite_numbers(item)?;
            }
        }
        Value::Array(items) => {
            for item in items {
                validate_finite_numbers(item)?;
            }
        }
        _ => {}
    }
    Ok(value)
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn char_before(text: &str, index: usize) -> Option<char> {
    text[..index].chars().next_back()
}

fn char_after(text: &str, index: usize) -> Option<char> {
    text[index..].chars().next()
}

fn starts_with_at(text: &str, index: usize, needle: &str) -> bool {
    text.get(index..index + needle.len()) == Some(needle)
}

fn contains_word(text: &str, word: &str) -> bool {
    let mut offset = 0;
    while let Some(position) = text[offset..].find(word) {
        let index = offset + position;
        let before_ok = char_before(text, index).is_none_or(|c| !is_word_char(c));
        let after = index + word.len();
        let after_ok = char_after(text, after).is_none_or(|c| !is_word_char(c));
        if before_ok && after_ok {
            return true;
        }
        let step = text[index..].chars().next().map_or(1, char::len_utf8);
        offset = index + step;
    }
    false
}

/// Match `\brate(?:[- ]?limit(?:ed|ing)?)?\b` without pulling in a regex crate.
///
/// The regex engine backtracks: when a separator (`-` or space) follows
/// `rate`, the bare `\brate\b` alternative succeeds even if the following
/// `limit...` ending fails the trailing boundary (e.g. `rate limits`,
/// `rate-limitedx`). The bare alternative only fails for the collapsed
/// forms (`ratelimit...`), where `limit`/`ed`/`ing` must end at a boundary.
fn rate_limit_match(text: &str) -> bool {
    let boundary_at = |end: usize| !char_after(text, end).is_some_and(is_word_char);
    for (index, _) in text.char_indices() {
        if !starts_with_at(text, index, "rate") {
            continue;
        }
        if char_before(text, index).is_some_and(is_word_char) {
            continue;
        }
        let after = index + 4;
        // Bare `\brate\b` (also the regex's backtracking fallback).
        if boundary_at(after) {
            return true;
        }
        let suffix_end =
            if starts_with_at(text, after, "-limit") || starts_with_at(text, after, " limit") {
                Some(after + 6)
            } else if starts_with_at(text, after, "limit") {
                Some(after + 5)
            } else {
                None
            };
        if let Some(end) = suffix_end
            && (boundary_at(end)
                || (starts_with_at(text, end, "ed") && boundary_at(end + 2))
                || (starts_with_at(text, end, "ing") && boundary_at(end + 3)))
        {
            return true;
        }
    }
    false
}

/// Bucket an error message so retry policy can distinguish causes.
pub fn classify_error(text: &str) -> &'static str {
    let low = text.to_lowercase();
    if rate_limit_match(&low) || contains_word(&low, "429") || low.contains("too many requests") {
        return "rate-limit";
    }
    if ["401", "403", "forbidden", "unauthorized", "login", "cookie"]
        .iter()
        .any(|needle| low.contains(needle))
    {
        return "auth/cookies";
    }
    if ["404", "not found", "does not exist"]
        .iter()
        .any(|needle| low.contains(needle))
    {
        return "not-found";
    }
    if ["config", "json", "syntax"]
        .iter()
        .any(|needle| low.contains(needle))
    {
        return "config";
    }
    if ["permission", "access is denied", "no such file", "path"]
        .iter()
        .any(|needle| low.contains(needle))
    {
        return "path";
    }
    if [
        "timed out",
        "connection",
        "network",
        "temporary failure",
        "ssl",
    ]
    .iter()
    .any(|needle| low.contains(needle))
    {
        return "network";
    }
    "unknown"
}

/// Neutralize CSV/spreadsheet formula injection by prefixing a quote.
pub fn sanitize_spreadsheet_cell(value: &str) -> String {
    if spreadsheet_formula_prefix(value.trim_start_matches('\'')) {
        format!("'{value}")
    } else {
        value.to_owned()
    }
}

pub(crate) fn spreadsheet_formula_prefix(value: &str) -> bool {
    value.starts_with(['=', '+', '-', '@', '\t', '\r', '\n'])
}

/// Whether a line looks like a runnable database entry (URL or gallery-dl command).
pub fn looks_like_database_entry(value: &str) -> bool {
    let text = value.trim();
    if text.is_empty() || text.starts_with('#') {
        return false;
    }
    if text.starts_with("http://") || text.starts_with("https://") {
        return true;
    }
    is_gallery_dl_invocation(&split_command(text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn false_values_parse() {
        assert!(is_false_value(" disabled "));
        assert!(!is_false_value("yes"));
    }

    #[test]
    fn boolean_uses_default_for_unknown() {
        assert!(!safe_bool(Some("false"), true));
        assert!(safe_bool(None, true));
    }

    #[test]
    fn integers_are_bounded() {
        assert_eq!(safe_int(Some("42"), 0, Some(0), Some(10)), 10);
        assert_eq!(safe_int(Some("1_0"), 0, Some(0), Some(100)), 10);
        assert_eq!(
            safe_int(Some("999999999999999999999999"), 0, Some(0), Some(32)),
            32
        );
        assert_eq!(safe_int(Some(""), 25, Some(0), Some(20)), 20);
    }

    #[test]
    fn return_code_wraps_windows_status() {
        assert_eq!(normalize_process_return_code(0xC000013A, -1), -1073741510);
    }

    #[test]
    fn reserved_name_is_prefixed() {
        assert_eq!(safe_filename("CON"), "_CON");
    }

    #[test]
    fn safe_filename_matches_python_sanitization() {
        assert_eq!(safe_filename("a\tb"), "a_b");
        assert_eq!(safe_filename("\tname\n"), "name");
        assert_eq!(safe_filename("   "), "untagged");
        assert_eq!(safe_filename(&"x".repeat(200)).len(), 120);
        assert_eq!(safe_filename("folder.  "), "folder");
    }

    #[test]
    fn service_policy_clamps_and_discards_malformed_values() {
        let policy = sanitize_service_policy(&json!({
            "Example": {"workers": 99, "retries": "2", "delay": ["broken"]},
            "example2": {"workers": -3, "retries": 100, "delay": 5},
            "not-a-service": 7,
            "": {"workers": 1},
        }));
        assert_eq!(policy.len(), 2);
        let example = policy.get("example").expect("example policy");
        assert_eq!(example.get("workers"), Some(&32));
        assert_eq!(example.get("retries"), Some(&2));
        assert_eq!(example.get("delay"), Some(&0));
        let second = policy.get("example2").expect("second policy");
        assert_eq!(second.get("workers"), Some(&0));
        assert_eq!(second.get("retries"), Some(&20));
        assert_eq!(second.get("delay"), Some(&5));
        assert!(sanitize_service_policy(&json!(null)).is_empty());
    }

    #[test]
    fn finite_numbers_accept_nested_containers() {
        let value = json!({"a": [1, 2.5, "text"], "b": null, "c": {"d": -4}});
        assert_eq!(validate_finite_numbers(&value), Ok(&value));
        assert!(validate_finite_numbers(&json!(1.5)).is_ok());
    }

    #[test]
    fn rate_limit_classification_wins_over_generic_connection_text() {
        assert_eq!(
            classify_error("Connection failed: HTTP 429 Too Many Requests"),
            "rate-limit"
        );
        assert_eq!(classify_error("rate-limited by server"), "rate-limit");
        assert_eq!(classify_error("ratelimit hit"), "rate-limit");
        assert_eq!(classify_error("error 429"), "rate-limit");
        assert_eq!(classify_error("Rate limit exceeded"), "rate-limit");
        assert_eq!(
            classify_error("HTTP 403: rate limit exceeded"),
            "rate-limit"
        );
        assert_eq!(classify_error("You are being rate limited"), "rate-limit");
    }

    #[test]
    fn specific_errors_win_over_generic_connection_wording() {
        assert_eq!(
            classify_error("Connection failed: HTTP 403 Forbidden"),
            "auth/cookies"
        );
        assert_eq!(
            classify_error("Network response: HTTP 404 Not Found"),
            "not-found"
        );
        assert_eq!(
            classify_error("Connection failed because config JSON is invalid"),
            "config"
        );
        assert_eq!(
            classify_error("Connection failed: output path has no such file"),
            "path"
        );
        assert_eq!(classify_error("SSL connection timed out"), "network");
    }

    #[test]
    fn rate_detection_does_not_match_inside_unrelated_words() {
        assert_eq!(
            classify_error("Generated output has an unknown failure"),
            "unknown"
        );
    }

    #[test]
    fn rate_limit_regex_backtracks_to_bare_rate_word() {
        // Python `\brate(?:[- ]?limit(?:ed|ing)?)?\b` backtracks to the bare
        // `rate` when a separator follows it, even if `limit...` does not
        // end at a word boundary.
        for text in [
            "rate",
            "rate limit",
            "rate limits",
            "rate limitx",
            "rate-limit",
            "rate-limitedx",
            "rate-limits",
            "rate-limite",
            "rate--limit",
            "rate  limit",
            "ratelimit",
            "ratelimited",
            "ratelimiting",
            "rate-limit-ed",
        ] {
            assert_eq!(classify_error(text), "rate-limit", "{text}");
        }
        // Collapsed forms have no separator, so the bare alternative fails
        // and `limit...` must itself end at a boundary.
        for text in [
            "rates",
            "ratelimits",
            "ratelimitx",
            "ratelimitedx",
            "ratelimitings",
            "xrate limit",
        ] {
            assert_eq!(classify_error(text), "unknown", "{text}");
        }
    }

    #[test]
    fn spreadsheet_formula_triggers_are_neutralized() {
        for value in ["=CMD()", "+1+1", "-2+3", "@SUM(A1:A2)", "\t=1", "\r=1"] {
            assert_eq!(sanitize_spreadsheet_cell(value), format!("'{value}"));
        }
        assert_eq!(
            sanitize_spreadsheet_cell("https://example.com"),
            "https://example.com"
        );
        assert_eq!(sanitize_spreadsheet_cell(""), "");
    }

    #[test]
    fn database_entries_are_urls_or_commands() {
        assert!(looks_like_database_entry("https://example.com/a"));
        assert!(looks_like_database_entry(
            "gallery-dl https://example.com/a"
        ));
        assert!(!looks_like_database_entry("# comment"));
        assert!(!looks_like_database_entry("   "));
        assert!(!looks_like_database_entry("just some text"));
    }
}
