//! Minimal `urllib.parse`-compatible URL splitting for management helpers.
//!
//! Only the pieces used by `oauth_target` and the clipboard inbox are
//! implemented: scheme, netloc, userinfo, hostname and port, with CPython's
//! validation errors for malformed bracketed hosts and invalid ports.

/// Result of splitting a URL the way `urllib.parse.urlsplit` does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedUrl {
    pub scheme: String,
    pub netloc: String,
    pub username: Option<String>,
    pub password: Option<String>,
    pub hostname: Option<String>,
    /// `Err(())` mirrors the `ValueError` raised by Python's `port` property.
    pub port: Result<Option<u16>, ()>,
}

impl Default for ParsedUrl {
    fn default() -> Self {
        Self {
            scheme: String::new(),
            netloc: String::new(),
            username: None,
            password: None,
            hostname: None,
            port: Ok(None),
        }
    }
}

fn split_scheme(url: &str) -> (String, &str) {
    let Some(colon) = url.find(':') else {
        return (String::new(), url);
    };
    let candidate = &url[..colon];
    let valid = !candidate.is_empty()
        && candidate
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic())
        && candidate
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    if valid {
        (candidate.to_ascii_lowercase(), &url[colon + 1..])
    } else {
        (String::new(), url)
    }
}

fn parse_port(text: &str) -> Result<Option<u16>, ()> {
    if text.is_empty() {
        return Ok(None);
    }
    // CPython requires an ASCII digit string before converting and then
    // checks the 0..=65535 range ("Port could not be cast..." otherwise).
    if !text.chars().all(|c| c.is_ascii_digit()) {
        return Err(());
    }
    let value: u32 = text
        .chars()
        .try_fold(0u32, |acc, c| {
            acc.checked_mul(10)?
                .checked_add(c.to_digit(10).unwrap_or(0))
        })
        .ok_or(())?;
    if value > 65535 {
        return Err(());
    }
    Ok(Some(value as u16))
}

fn validate_bracketed_host(host: &str) -> Result<(), String> {
    let address_text = host.split('%').next().unwrap_or(host);
    if address_text.parse::<std::net::Ipv6Addr>().is_ok() {
        return Ok(());
    }
    if let Some(future) = address_text
        .strip_prefix('v')
        .or_else(|| address_text.strip_prefix('V'))
        && let Some((version, address)) = future.split_once('.')
        && !version.is_empty()
        && version.bytes().all(|byte| byte.is_ascii_hexdigit())
        && !address.is_empty()
        && address
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=:".contains(&byte))
    {
        return Ok(());
    }
    if address_text.parse::<std::net::Ipv4Addr>().is_ok() {
        return Err("An IPv4 address cannot be in brackets".to_owned());
    }
    Err(format!(
        "'{host}' does not appear to be an IPv4 or IPv6 address"
    ))
}

fn parse_netloc(netloc: &str, parsed: &mut ParsedUrl) -> Result<(), String> {
    let hostinfo = match netloc.rfind('@') {
        Some(at) => {
            let userinfo = &netloc[..at];
            if userinfo.contains(['[', ']']) {
                return Err("Invalid IPv6 URL".to_owned());
            }
            match userinfo.split_once(':') {
                Some((username, password)) => {
                    parsed.username = Some(username.to_owned());
                    parsed.password = Some(password.to_owned());
                }
                None => parsed.username = Some(userinfo.to_owned()),
            }
            &netloc[at + 1..]
        }
        None => netloc,
    };
    if let Some(after_bracket) = hostinfo.strip_prefix('[') {
        let close = after_bracket
            .find(']')
            .ok_or_else(|| "Invalid IPv6 URL".to_owned())?;
        let host = &after_bracket[..close];
        validate_bracketed_host(host)?;
        parsed.hostname = (!host.is_empty()).then(|| host.to_lowercase());
        let remainder = &after_bracket[close + 1..];
        if !remainder.is_empty() && !remainder.starts_with(':') {
            return Err("Invalid IPv6 URL".to_owned());
        }
        parsed.port = match remainder.strip_prefix(':') {
            Some(port_text) => parse_port(port_text),
            None => Ok(None),
        };
        return Ok(());
    }
    if hostinfo.contains(['[', ']']) {
        return Err("Invalid IPv6 URL".to_owned());
    }
    match hostinfo.split_once(':') {
        Some((host, port_text)) => {
            parsed.hostname = (!host.is_empty()).then(|| host.to_lowercase());
            parsed.port = parse_port(port_text);
        }
        None => parsed.hostname = (!hostinfo.is_empty()).then(|| hostinfo.to_lowercase()),
    }
    Ok(())
}

/// Split `raw` like `urllib.parse.urlsplit` (`+ hostname`/`port` validation).
pub fn parse_url(raw: &str) -> Result<ParsedUrl, String> {
    // CPython removes tab, carriage return and newline characters anywhere in
    // the URL before parsing.
    let cleaned: String = raw
        .chars()
        .filter(|c| !matches!(c, '\t' | '\r' | '\n'))
        .collect();
    let url = cleaned.trim_start_matches(|c: char| c <= ' ');
    let (scheme, rest) = split_scheme(url);
    let (netloc, _after) = match rest.strip_prefix("//") {
        Some(without_slashes) => {
            let end = without_slashes
                .find(['/', '?', '#'])
                .unwrap_or(without_slashes.len());
            (&without_slashes[..end], &without_slashes[end..])
        }
        None => ("", rest),
    };
    let mut parsed = ParsedUrl {
        scheme,
        netloc: netloc.to_owned(),
        ..ParsedUrl::default()
    };
    if !netloc.is_empty() {
        parse_netloc(netloc, &mut parsed)?;
    }
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_scheme_host_userinfo_and_port() {
        let parsed = parse_url("https://user:pass@Example.COM:8080/path?q=1").expect("url");
        assert_eq!(parsed.scheme, "https");
        assert_eq!(parsed.hostname.as_deref(), Some("example.com"));
        assert_eq!(parsed.username.as_deref(), Some("user"));
        assert_eq!(parsed.password.as_deref(), Some("pass"));
        assert_eq!(parsed.port, Ok(Some(8080)));
        assert_eq!(parsed.netloc, "user:pass@Example.COM:8080");
    }

    #[test]
    fn handles_scheme_relative_urls() {
        let parsed = parse_url("//mastodon.social").expect("url");
        assert_eq!(parsed.scheme, "");
        assert_eq!(parsed.hostname.as_deref(), Some("mastodon.social"));
    }

    #[test]
    fn rejects_malformed_bracketed_hosts() {
        assert_eq!(
            parse_url("https://[invalid"),
            Err("Invalid IPv6 URL".to_owned())
        );
        assert!(parse_url("https://[x]/a").is_err());
        assert!(parse_url("https://[127.0.0.1]/a").is_err());
        let parsed = parse_url("https://[::1]:8080/a").expect("ipv6");
        assert_eq!(parsed.hostname.as_deref(), Some("::1"));
        assert_eq!(parsed.port, Ok(Some(8080)));
        assert!(parse_url("http://a[b]/x").is_err());
        assert!(parse_url("http://a]b/x").is_err());
        assert!(parse_url("http://a[b]:80/x").is_err());
        assert!(parse_url("http://x[y]@a/x").is_err());
        assert!(parse_url("http://[v1.fe]/x").is_ok());
    }

    #[test]
    fn invalid_ports_are_reported_like_python() {
        assert_eq!(parse_url("http://host:abc/").expect("url").port, Err(()));
        assert_eq!(parse_url("http://host:99999/").expect("url").port, Err(()));
        assert_eq!(parse_url("http://host:+80/").expect("url").port, Err(()));
        assert_eq!(parse_url("http://host: 80/").expect("url").port, Err(()));
        assert_eq!(parse_url("http://host:/").expect("url").port, Ok(None));
        assert_eq!(parse_url("http://host:0/").expect("url").port, Ok(Some(0)));
    }
}
