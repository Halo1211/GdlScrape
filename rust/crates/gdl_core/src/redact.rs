pub const REDACTED: &str = "***REDACTED***";
const SENSITIVE: &[&str] = &[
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
    "credential",
    "credentials",
    "signature",
];
pub fn is_sensitive_option_key(key: &str) -> bool {
    let k = key.trim().to_ascii_lowercase().replace('_', "-");
    !k.is_empty()
        && (SENSITIVE.iter().any(|s| {
            let s = s.replace('_', "-");
            k == s || k.ends_with(&format!(".{s}"))
        }) || [
            "-credential",
            "-credentials",
            "-password",
            "-secret",
            "-signature",
            "-token",
            ".credential",
            ".credentials",
            ".password",
            ".secret",
            ".signature",
            ".token",
        ]
        .iter()
        .any(|s| k.ends_with(s)))
}
fn redact_url(value: &str) -> String {
    let mut out = value.to_owned();
    if let Some(scheme) = out.find("://") {
        let start = scheme + 3;
        if let Some(end_rel) = out[start..].find(['/', '?', '#', ' ']) {
            let end = start + end_rel;
            if let Some(at) = out[start..end].rfind('@') {
                out.replace_range(start..start + at, REDACTED);
            }
        }
    }
    let bytes = out.as_bytes();
    let mut result = String::new();
    let mut i = 0;
    while i < bytes.len() {
        let sep = bytes[i] as char;
        if matches!(sep, '?' | '&' | '#') {
            let key_start = i + 1;
            if let Some(eq) = out[key_start..].find('=') {
                let key = &out[key_start..key_start + eq];
                let val_start = key_start + eq + 1;
                let val_end = out[val_start..]
                    .find(['&', '#', ' '])
                    .map_or(out.len(), |n| val_start + n);
                result.push(sep);
                result.push_str(key);
                result.push('=');
                result.push_str(if is_sensitive_option_key(key) {
                    REDACTED
                } else {
                    &out[val_start..val_end]
                });
                i = val_end;
                continue;
            }
        }
        let c = out[i..].chars().next().unwrap_or_default();
        result.push(c);
        i += c.len_utf8();
    }
    result
}
pub fn redact_sensitive_text(text: &str) -> String {
    let mut value = redact_url(text);
    let mut words = value
        .split_whitespace()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let flags = [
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
    let mut i = 0;
    while i < words.len() {
        let token = words[i].clone();
        if flags.contains(&token.as_str()) && i + 1 < words.len() {
            words[i + 1] = REDACTED.into();
            i += 2;
            continue;
        }
        if let Some((k, _)) = token.split_once('=')
            && is_sensitive_option_key(k)
        {
            words[i] = format!("{k}={REDACTED}");
        }
        i += 1;
    }
    value = words.join(" ");
    value
}
pub fn redact_sensitive_argv(argv: &[String]) -> Vec<String> {
    let mut out = argv.iter().map(|s| redact_url(s)).collect::<Vec<_>>();
    let flags = [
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
    let mut i = 0;
    while i < out.len() {
        if flags.contains(&out[i].as_str()) && i + 1 < out.len() {
            out[i + 1] = REDACTED.into();
            i += 2;
            continue;
        }
        if let Some((key, _)) = out[i].split_once('=')
            && is_sensitive_option_key(key)
        {
            out[i] = format!("{key}={REDACTED}");
        }
        out[i] = redact_sensitive_text(&out[i]);
        i += 1;
    }
    out
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recognizes_suffix_secrets_without_false_positive() {
        assert!(is_sensitive_option_key("extractor.api_key"));
        assert!(!is_sensitive_option_key("username_display"));
    }
    #[test]
    fn masks_flags_and_query_parameters() {
        let x = redact_sensitive_text("--password secret https://x/?access_token=abc&item=1");
        assert!(!x.contains("secret"));
        assert!(!x.contains("abc"));
        assert!(x.contains("item=1"));
    }
    #[test]
    fn argv_redaction_does_not_mutate_input() {
        let a = vec!["--password".into(), "secret".into()];
        let b = redact_sensitive_argv(&a);
        assert_eq!(a[1], "secret");
        assert_eq!(b[1], REDACTED);
    }
}
