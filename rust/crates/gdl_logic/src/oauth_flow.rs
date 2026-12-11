//! Site-specific instructions and safe localhost OAuth callback relay.
//!
//! Ported from `gallery_dl_app/oauth_flow.py`.

use std::collections::BTreeMap;
use std::net::Ipv6Addr;

/// Sites whose OAuth1 callback passes through gallery-dl's local server.
pub const OAUTH1_SITES: &[&str] = &["flickr", "smugmug", "tumblr"];
/// Sites whose OAuth2 callback passes through gallery-dl's local server.
pub const OAUTH2_SITES: &[&str] = &["deviantart", "reddit", "mastodon"];

fn normalize_site(site: &str) -> String {
    site.trim().to_lowercase()
}

fn is_oauth1_site(site: &str) -> bool {
    OAUTH1_SITES.contains(&site)
}

fn is_oauth2_site(site: &str) -> bool {
    OAUTH2_SITES.contains(&site)
}

fn uses_localhost_callback(site: &str) -> bool {
    is_oauth1_site(site) || is_oauth2_site(site)
}

/// Site-specific OAuth instructions shown before the browser flow starts.
pub fn oauth_flow_guidance(site: &str) -> Result<&'static str, String> {
    let site = normalize_site(site);
    match site.as_str() {
        "pixiv" => Ok(
            "Pixiv: open Developer Tools (F12) > Network before signing in. \
             Copy the code parameter from the callback request and send it here quickly; \
             gallery-dl says the code expires after 30 seconds.",
        ),
        "flickr" => Ok(
            "Flickr requires your own API key and API secret in extractor.flickr before OAuth. \
             The authorization page returns through gallery-dl's HTTPS redirect page to localhost:6414. \
             If the local callback does not arrive, paste the full callback URL here.",
        ),
        "deviantart" => Ok(
            "DeviantArt returns through gallery-dl's HTTPS redirect page to localhost:6414. \
             A custom client ID must register that HTTPS redirect URI. \
             If the local callback does not arrive, paste the full callback URL here.",
        ),
        "mastodon" => Ok(
            "Mastodon may first register an application on the selected instance. \
             After approval the browser returns to localhost:6414. \
             If that fails, paste the full callback URL here.",
        ),
        _ if uses_localhost_callback(&site) => Ok(
            "Authorize in the browser and allow its redirect to localhost:6414. \
             If the local callback does not arrive, paste the full callback URL here.",
        ),
        _ => Err("Unsupported OAuth site".to_owned()),
    }
}

struct ParsedUrl {
    scheme: String,
    username: Option<String>,
    password: Option<String>,
    hostname: Option<String>,
    port: Result<Option<u16>, ()>,
    path: String,
    query: String,
    fragment: String,
}

/// Accept only a gallery-dl OAuth callback and relay it to local port 6414.
pub fn local_oauth_callback_url(site: &str, response: &str) -> Result<String, String> {
    let site = normalize_site(site);
    if !uses_localhost_callback(&site) {
        return Err("This site does not use a localhost OAuth callback".to_owned());
    }
    let response = response.trim();
    if response.contains(['\r', '\n', '\0']) {
        return Err("Paste one complete callback URL".to_owned());
    }
    let parsed = parse_url(response)?;
    let port = parsed
        .port
        .map_err(|()| "Callback URL has an invalid port".to_owned())?;
    if parsed
        .username
        .as_deref()
        .is_some_and(|value| !value.is_empty())
        || parsed
            .password
            .as_deref()
            .is_some_and(|value| !value.is_empty())
        || !parsed.fragment.is_empty()
    {
        return Err("Paste the callback URL without credentials or a fragment".to_owned());
    }
    let is_redirect_page = parsed.scheme == "https"
        && parsed.hostname.as_deref() == Some("mikf.github.io")
        && parsed.path == "/gallery-dl/oauth-redirect.html"
        && port.is_none();
    let is_local = parsed.scheme == "http"
        && matches!(
            parsed.hostname.as_deref(),
            Some("localhost") | Some("127.0.0.1")
        )
        && port == Some(6414)
        && matches!(parsed.path.as_str(), "" | "/");
    if !is_redirect_page && !is_local {
        return Err(
            "Paste the official gallery-dl redirect or localhost:6414 callback URL".to_owned(),
        );
    }
    let query = parse_query(&parsed.query);
    let required: &[&str] = if is_oauth1_site(&site) {
        &["oauth_token", "oauth_verifier"]
    } else {
        &["state", "code"]
    };
    let mut missing: Vec<&str> = required
        .iter()
        .copied()
        .filter(|key| !query.contains_key(*key))
        .collect();
    if !missing.is_empty() {
        missing.sort_unstable();
        return Err(format!("Callback URL is missing {}", missing.join(", ")));
    }
    for key in required {
        let values = query.get(*key).map_or(&[][..], Vec::as_slice);
        if values.len() != 1 || values.first().is_some_and(|value| value.trim().is_empty()) {
            return Err(
                "Callback URL must contain one non-empty value for each required parameter"
                    .to_owned(),
            );
        }
    }
    // gallery-dl's local OAuth server reads at most 1024 bytes of the HTTP
    // request. Leave room for the request line and headers.
    if parsed.query.chars().count() > 900 || !parsed.query.is_ascii() {
        return Err("Callback query is invalid or too long".to_owned());
    }
    Ok(format!("http://localhost:6414/?{}", parsed.query))
}

fn parse_url(raw: &str) -> Result<ParsedUrl, String> {
    // Python's urlsplit strips tab/newline characters anywhere in the URL
    // (carriage returns and newlines were already rejected by the caller).
    let cleaned: String = raw.chars().filter(|&c| c != '\t').collect();
    let url = cleaned.trim_start_matches(|c: char| c <= ' ');

    let (scheme, rest) = split_scheme(url);
    let (authority, after_authority) = match rest.strip_prefix("//") {
        Some(without_slashes) => {
            let end = without_slashes
                .find(['/', '?', '#'])
                .unwrap_or(without_slashes.len());
            (Some(&without_slashes[..end]), &without_slashes[end..])
        }
        None => (None, rest),
    };

    let (path_and_query, fragment) = match after_authority.find('#') {
        Some(index) => (
            &after_authority[..index],
            after_authority[index + 1..].to_owned(),
        ),
        None => (after_authority, String::new()),
    };
    let (path, query) = match path_and_query.find('?') {
        Some(index) => (
            path_and_query[..index].to_owned(),
            path_and_query[index + 1..].to_owned(),
        ),
        None => (path_and_query.to_owned(), String::new()),
    };

    let mut parsed = ParsedUrl {
        scheme,
        username: None,
        password: None,
        hostname: None,
        port: Ok(None),
        path,
        query,
        fragment,
    };
    if let Some(authority) = authority {
        parse_authority(authority, &mut parsed)?;
    }
    Ok(parsed)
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
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        && !url[..colon].contains(['/', '?', '#']);
    if valid {
        (candidate.to_lowercase(), &url[colon + 1..])
    } else {
        (String::new(), url)
    }
}

fn parse_authority(authority: &str, parsed: &mut ParsedUrl) -> Result<(), String> {
    let hostinfo = match authority.rfind('@') {
        Some(at) => {
            let userinfo = &authority[..at];
            match userinfo.split_once(':') {
                Some((username, password)) => {
                    parsed.username = Some(username.to_owned());
                    parsed.password = Some(password.to_owned());
                }
                None => parsed.username = Some(userinfo.to_owned()),
            }
            &authority[at + 1..]
        }
        None => authority,
    };

    if let Some(after_bracket) = hostinfo.strip_prefix('[') {
        let close = after_bracket
            .find(']')
            .ok_or_else(|| "Invalid IPv6 URL".to_owned())?;
        let host = &after_bracket[..close];
        validate_bracketed_host(host)?;
        parsed.hostname = Some(host.to_lowercase());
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

    match hostinfo.split_once(':') {
        Some((host, port_text)) => {
            parsed.hostname = Some(host.to_lowercase());
            parsed.port = parse_port(port_text);
        }
        None => parsed.hostname = Some(hostinfo.to_lowercase()),
    }
    Ok(())
}

fn validate_bracketed_host(host: &str) -> Result<(), String> {
    let address_text = host.split('%').next().unwrap_or(host);
    if address_text.parse::<Ipv6Addr>().is_ok() {
        return Ok(());
    }
    if address_text.parse::<std::net::Ipv4Addr>().is_ok() {
        return Err("An IPv4 address cannot be in brackets".to_owned());
    }
    Err(format!(
        "'{host}' does not appear to be an IPv4 or IPv6 address"
    ))
}

fn parse_port(port_text: &str) -> Result<Option<u16>, ()> {
    if port_text.is_empty() {
        return Ok(None);
    }
    if !port_text.chars().all(|c| c.is_ascii_digit()) {
        return Err(());
    }
    let mut value: u32 = 0;
    for c in port_text.chars() {
        let digit = c.to_digit(10).ok_or(())?;
        value = value
            .checked_mul(10)
            .and_then(|v| v.checked_add(digit))
            .ok_or(())?;
        if value > 65535 {
            return Err(());
        }
    }
    Ok(Some(value as u16))
}

/// Equivalent of `parse_qs(query, keep_blank_values=True)`: values are
/// percent-decoded UTF-8 with replacement, `+` becomes a space, and blank
/// values are kept.
fn parse_query(query: &str) -> BTreeMap<String, Vec<String>> {
    let mut values: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for field in query.split('&') {
        if field.is_empty() {
            continue;
        }
        let (name, value) = match field.split_once('=') {
            Some((name, value)) => (name, value),
            None => (field, ""),
        };
        values
            .entry(unquote_plus(name))
            .or_default()
            .push(unquote_plus(value));
    }
    values
}

fn unquote_plus(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut bytes: Vec<u8> = Vec::with_capacity(text.len());
    let mut index = 0;
    while index < chars.len() {
        let c = chars[index];
        index += 1;
        match c {
            '+' => bytes.push(b' '),
            '%' => {
                let decoded = chars
                    .get(index)
                    .and_then(|a| a.to_digit(16))
                    .and_then(|high| {
                        chars
                            .get(index + 1)
                            .and_then(|b| b.to_digit(16))
                            .map(|low| (high * 16 + low) as u8)
                    });
                match decoded {
                    Some(byte) => {
                        bytes.push(byte);
                        index += 2;
                    }
                    None => bytes.push(b'%'),
                }
            }
            other => {
                let mut pending = [0u8; 4];
                bytes.extend_from_slice(other.encode_utf8(&mut pending).as_bytes());
            }
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oauth_guidance_and_manual_callbacks_cover_multiple_sites() {
        for site in [
            "deviantart",
            "reddit",
            "flickr",
            "smugmug",
            "tumblr",
            "mastodon",
        ] {
            assert!(
                oauth_flow_guidance(site)
                    .expect("guidance")
                    .contains("localhost:6414"),
                "{site}"
            );
        }
        assert!(
            oauth_flow_guidance("pixiv")
                .expect("pixiv guidance")
                .contains("30 seconds")
        );
        assert_eq!(
            local_oauth_callback_url(
                "deviantart",
                "https://mikf.github.io/gallery-dl/oauth-redirect.html?state=abc&code=xyz",
            )
            .expect("oauth2 callback"),
            "http://localhost:6414/?state=abc&code=xyz"
        );
        assert_eq!(
            local_oauth_callback_url(
                "smugmug",
                "http://localhost:6414/?oauth_token=abc&oauth_verifier=xyz",
            )
            .expect("oauth1 callback"),
            "http://localhost:6414/?oauth_token=abc&oauth_verifier=xyz"
        );
        for response in [
            "https://evil.example/?state=abc&code=xyz",
            "http://localhost:9999/?state=abc&code=xyz",
            "http://localhost:6414/?code=xyz",
            "http://localhost:6414/?state=abc&code=xyz\r\nHost: evil",
            "http://localhost:invalid/?state=abc&code=xyz",
        ] {
            assert!(
                local_oauth_callback_url("reddit", response).is_err(),
                "{response:?}"
            );
        }
        let too_long = format!("http://localhost:6414/?state=abc&code={}", "x".repeat(901));
        assert!(local_oauth_callback_url("reddit", &too_long).is_err());
    }

    #[test]
    fn oauth_callback_rejects_blank_or_duplicate_required_values() {
        for query in [
            "state=&code=sample",
            "state=sample&code=",
            "state=sample&code=one&code=two",
        ] {
            assert!(
                local_oauth_callback_url("reddit", &format!("http://localhost:6414/?{query}"))
                    .is_err(),
                "{query}"
            );
        }
    }

    #[test]
    fn oauth_guidance_rejects_unsupported_sites() {
        assert_eq!(
            oauth_flow_guidance("unknown-site"),
            Err("Unsupported OAuth site".to_owned())
        );
        assert_eq!(
            local_oauth_callback_url("pixiv", "http://localhost:6414/?state=abc&code=xyz",),
            Err("This site does not use a localhost OAuth callback".to_owned())
        );
    }

    #[test]
    fn oauth_callback_rejects_credentials_fragment_and_missing_params() {
        assert_eq!(
            local_oauth_callback_url("reddit", "http://user@localhost:6414/?state=abc&code=xyz",),
            Err("Paste the callback URL without credentials or a fragment".to_owned())
        );
        assert!(
            local_oauth_callback_url(
                "reddit",
                "http://localhost:6414/?state=abc&code=xyz#fragment",
            )
            .is_err()
        );
        assert_eq!(
            local_oauth_callback_url(
                "flickr",
                "https://mikf.github.io/gallery-dl/oauth-redirect.html?oauth_token=abc",
            ),
            Err("Callback URL is missing oauth_verifier".to_owned())
        );
    }
}
