//! Clipboard-to-queue inbox ported from the non-widget half of
//! `_on_clipboard_changed`.
//!
//! `QApplication.clipboard()` and the status bar are GUI concerns; the caller
//! feeds clipboard text in and applies the returned outcome.

use std::collections::BTreeSet;

/// Maximum clipboard text length accepted (characters).
pub const MAX_CLIPBOARD_TEXT_CHARS: usize = 65_536;
/// Maximum number of URL candidates considered per clipboard change.
pub const MAX_CLIPBOARD_URLS: usize = 50;
/// Status-bar timeout used by `_on_clipboard_changed` (milliseconds).
pub const CLIPBOARD_STATUS_TIMEOUT_MS: u64 = 4000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardInboxOutcome {
    /// Nothing to add.
    Ignored,
    /// New URLs were accepted; `combined` is the new queue text.
    Added { combined: String, count: usize },
    /// The existing queue could not be parsed; it is left untouched.
    QueueUnparsable(String),
    /// The combined queue would be rejected; the original text is unchanged.
    AdditionsRejected(String),
}

/// Extract HTTP(S) URL candidates from clipboard prose
/// (`re.findall(r"https?://[^\s<>\"']+", text)`).
pub fn find_http_urls(text: &str) -> Vec<&str> {
    let mut urls = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let Some(offset) = text[start..].find("http") else {
            break;
        };
        let index = start + offset;
        let after_scheme = if text[index..].starts_with("https://") {
            index + "https://".len()
        } else if text[index..].starts_with("http://") {
            index + "http://".len()
        } else {
            start = index + 1;
            continue;
        };
        let mut end = after_scheme;
        for (relative, c) in text[after_scheme..].char_indices() {
            if c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\'') {
                break;
            }
            end = after_scheme + relative + c.len_utf8();
        }
        if end > after_scheme {
            urls.push(&text[index..end]);
        }
        start = end.max(after_scheme);
    }
    urls
}

fn url_is_acceptable(url: &str, allowed: &BTreeSet<String>) -> bool {
    let parsed = match crate::urls::parse_url(url) {
        Ok(parsed) => parsed,
        Err(_) => return false,
    };
    let port = match parsed.port {
        Ok(port) => port,
        Err(()) => return false,
    };
    if !matches!(parsed.scheme.as_str(), "http" | "https")
        || parsed.hostname.is_none()
        || parsed.username.is_some()
        || parsed.password.is_some()
        || parsed.netloc.ends_with(':')
        || port == Some(0)
        || url.chars().any(|c| (c as u32) < 32 || c == '\u{7f}')
    {
        return false;
    }
    let Some(hostname) = parsed.hostname else {
        return false;
    };
    let host = hostname.to_lowercase();
    allowed.is_empty()
        || allowed
            .iter()
            .any(|item| host == *item || host.ends_with(&format!(".{item}")))
}

/// Normalize, validate and de-duplicate URL candidates from clipboard text.
pub fn clipboard_url_candidates(text: &str, allowed_hosts: &str) -> Vec<String> {
    let allowed: BTreeSet<String> = allowed_hosts
        .split(',')
        .map(|host| host.trim().to_lowercase())
        .filter(|host| !host.is_empty())
        .collect();
    let mut candidates: Vec<String> = Vec::new();
    for raw in find_http_urls(text).into_iter().take(MAX_CLIPBOARD_URLS) {
        let url = crate::helpers::normalize_clipboard_url_candidate(raw);
        if !url_is_acceptable(&url, &allowed) {
            continue;
        }
        if !candidates.contains(&url) {
            candidates.push(url);
        }
    }
    candidates
}

/// State of the clipboard inbox (`_last_clipboard_text` and its settings).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClipboardInbox {
    pub enabled: bool,
    pub allowed_hosts: String,
    last_text: String,
}

impl ClipboardInbox {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn last_text(&self) -> &str {
        &self.last_text
    }

    /// Forget the last text so the same clipboard content can be retried
    /// after the queue is fixed (Python does this on parse failures).
    pub fn reset(&mut self) {
        self.last_text.clear();
    }

    /// Process one clipboard change against the current queue text.
    ///
    /// The GUI must additionally skip this while the management dialog is
    /// closed or workers are active, exactly like `_on_clipboard_changed`.
    pub fn poll(&mut self, clipboard_text: &str, queue_text: &str) -> ClipboardInboxOutcome {
        if !self.enabled {
            return ClipboardInboxOutcome::Ignored;
        }
        let text = clipboard_text.trim();
        if text.is_empty()
            || text == self.last_text
            || text.chars().count() > MAX_CLIPBOARD_TEXT_CHARS
        {
            return ClipboardInboxOutcome::Ignored;
        }
        self.last_text = text.to_owned();
        let candidates = clipboard_url_candidates(text, &self.allowed_hosts);
        if candidates.is_empty() {
            return ClipboardInboxOutcome::Ignored;
        }
        let existing: BTreeSet<String> = match gdl_core::parse_text_database(queue_text) {
            Ok(jobs) => jobs.into_iter().map(|job| job.url).collect(),
            Err(error) => {
                // A queue that is already oversized/malformed must not turn a
                // harmless clipboard change into an uncaught callback error.
                self.reset();
                return ClipboardInboxOutcome::QueueUnparsable(error);
            }
        };
        let additions: Vec<String> = candidates
            .into_iter()
            .filter(|url| !existing.contains(url))
            .collect();
        if additions.is_empty() {
            return ClipboardInboxOutcome::Ignored;
        }
        let current = queue_text.trim_end();
        let combined = format!(
            "{}{}",
            if current.is_empty() {
                String::new()
            } else {
                format!("{current}\n")
            },
            additions.join("\n")
        );
        if let Err(error) = gdl_core::parse_text_database(&combined) {
            self.reset();
            return ClipboardInboxOutcome::AdditionsRejected(error);
        }
        ClipboardInboxOutcome::Added {
            combined,
            count: additions.len(),
        }
    }

    /// Log line for an accepted clipboard change.
    pub fn added_log(count: usize) -> String {
        format!("[clipboard inbox] added {count} URL(s)")
    }

    /// Status-bar message for an accepted clipboard change.
    pub fn added_status(count: usize) -> String {
        format!("Clipboard Inbox added {count} URL(s)")
    }

    /// Log line for an unparsable queue in the current implementation.
    pub fn unparsable_queue_log(error: &str) -> String {
        format!("[clipboard inbox] current queue could not be parsed: {error}")
    }

    /// Log line when additions are rejected.
    pub fn rejected_additions_log(error: &str) -> String {
        format!("[clipboard inbox] additions rejected; queue kept intact: {error}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_http_urls_like_the_regex() {
        let text = "see https://example.com/a, and http://b.test/x).";
        assert_eq!(
            find_http_urls(text),
            vec!["https://example.com/a,", "http://b.test/x)."]
        );
        assert!(find_http_urls("no links here").is_empty());
        // A scheme without any following non-space character is not a match.
        assert!(find_http_urls("https:// ").is_empty());
    }

    #[test]
    fn rejects_urls_with_credentials_or_bad_ports() {
        let candidates = clipboard_url_candidates(
            "https://user:pass@example.com/a https://example.com:0/b https://ok.example/c",
            "",
        );
        assert_eq!(candidates, ["https://ok.example/c"]);
    }

    #[test]
    fn filters_by_allowed_hosts() {
        let candidates = clipboard_url_candidates(
            "https://sub.pixiv.net/a https://example.com/b https://x.com/c",
            "pixiv.net, X.com",
        );
        assert_eq!(candidates, ["https://sub.pixiv.net/a", "https://x.com/c"]);
    }

    #[test]
    fn limits_candidates_and_deduplicates() {
        let text = (0..60)
            .map(|index| format!("https://example.com/{index}"))
            .collect::<Vec<_>>()
            .join(" ");
        let candidates = clipboard_url_candidates(&text, "");
        assert_eq!(candidates.len(), MAX_CLIPBOARD_URLS);
        let repeated = clipboard_url_candidates("https://a.test/x https://a.test/x", "");
        assert_eq!(repeated, ["https://a.test/x"]);
    }

    #[test]
    fn oversized_existing_queue_does_not_escape_clipboard_callback() {
        let mut inbox = ClipboardInbox {
            enabled: true,
            ..ClipboardInbox::new()
        };
        let oversized = "x".repeat(gdl_core::MAX_COMMAND_LINE_CHARS + 1);
        let outcome = inbox.poll("https://example.com/new", &oversized);
        assert!(matches!(outcome, ClipboardInboxOutcome::QueueUnparsable(_)));
        // The text is forgotten so it can be retried once the queue is fixed.
        assert_eq!(inbox.last_text(), "");
    }

    #[test]
    fn malformed_ipv6_candidate_is_ignored_without_crashing() {
        let mut inbox = ClipboardInbox {
            enabled: true,
            ..ClipboardInbox::new()
        };
        assert_eq!(
            inbox.poll("Look at https://[invalid", ""),
            ClipboardInboxOutcome::Ignored
        );
    }

    #[test]
    fn adds_new_urls_to_the_queue() {
        let mut inbox = ClipboardInbox {
            enabled: true,
            ..ClipboardInbox::new()
        };
        let outcome = inbox.poll("https://example.com/new", "https://example.com/old");
        assert_eq!(
            outcome,
            ClipboardInboxOutcome::Added {
                combined: "https://example.com/old\nhttps://example.com/new".to_owned(),
                count: 1,
            }
        );
        assert_eq!(inbox.last_text(), "https://example.com/new");
        assert_eq!(
            ClipboardInbox::added_log(1),
            "[clipboard inbox] added 1 URL(s)"
        );
        assert_eq!(
            ClipboardInbox::added_status(1),
            "Clipboard Inbox added 1 URL(s)"
        );
    }

    #[test]
    fn duplicate_and_unchanged_text_is_ignored() {
        let mut inbox = ClipboardInbox {
            enabled: true,
            ..ClipboardInbox::new()
        };
        // Already in the queue: nothing added, but the text is remembered.
        assert_eq!(
            inbox.poll("https://example.com/a", "https://example.com/a"),
            ClipboardInboxOutcome::Ignored
        );
        assert_eq!(
            inbox.poll("https://example.com/b", ""),
            ClipboardInboxOutcome::Added {
                combined: "https://example.com/b".to_owned(),
                count: 1
            }
        );
        // Same clipboard text is not processed twice.
        assert_eq!(
            inbox.poll("https://example.com/b", ""),
            ClipboardInboxOutcome::Ignored
        );
    }

    #[test]
    fn disabled_inbox_ignores_text() {
        let mut inbox = ClipboardInbox::new();
        assert_eq!(
            inbox.poll("https://example.com/a", ""),
            ClipboardInboxOutcome::Ignored
        );
        assert_eq!(inbox.last_text(), "");
    }

    #[test]
    fn oversized_clipboard_text_is_ignored() {
        let mut inbox = ClipboardInbox {
            enabled: true,
            ..ClipboardInbox::new()
        };
        let text = format!(
            "https://example.com/{}",
            "x".repeat(MAX_CLIPBOARD_TEXT_CHARS)
        );
        assert_eq!(inbox.poll(&text, ""), ClipboardInboxOutcome::Ignored);
        assert_eq!(inbox.last_text(), "");
    }

    #[test]
    fn log_messages_match_the_python_wording() {
        assert_eq!(CLIPBOARD_STATUS_TIMEOUT_MS, 4000);
        assert_eq!(
            ClipboardInbox::unparsable_queue_log("bad"),
            "[clipboard inbox] current queue could not be parsed: bad"
        );
        assert_eq!(
            ClipboardInbox::rejected_additions_log("bad"),
            "[clipboard inbox] additions rejected; queue kept intact: bad"
        );
    }
}
