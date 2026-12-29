//! Queue/database text parsing ported from `gallery_dl_app/core.py`.

use std::collections::{BTreeMap, HashMap};

use crate::{
    DownloadJob, append_extra_args_to_command, is_false_value, is_gallery_dl_invocation,
    looks_like_database_entry, quote_arg_for_preview, split_command,
};

/// Maximum number of runnable jobs accepted from one queue source.
pub const MAX_QUEUE_JOBS: usize = 20_000;
/// Maximum length of one queue/command line.
pub const MAX_COMMAND_LINE_CHARS: usize = 64 * 1024;
/// Metadata/comment rows are useful, but a file with millions of comment-only
/// rows must not bypass [`MAX_QUEUE_JOBS`] and monopolize the UI thread.
pub const MAX_QUEUE_SOURCE_ROWS: usize = MAX_QUEUE_JOBS * 4;

/// Extract the hostname from a URL authority the way `urllib.parse` does,
/// returning `None` where Python raises `ValueError` (malformed bracketed
/// IPv6 hosts). Brackets are removed and the userinfo/port dropped.
fn url_hostname(authority: &str) -> Option<String> {
    let host_port = authority.rsplit('@').next().unwrap_or("");
    if let Some(open) = host_port.find('[') {
        if open != 0 {
            return None;
        }
        let after_open = &host_port[open + 1..];
        let close = after_open.find(']')?;
        let inner = &after_open[..close];
        let rest = &after_open[close + 1..];
        if !rest.is_empty() && !rest.starts_with(':') {
            return None;
        }
        inner.parse::<std::net::IpAddr>().ok()?;
        Some(inner.to_owned())
    } else if host_port.contains(']') {
        None
    } else {
        Some(host_port.split(':').next().unwrap_or("").to_owned())
    }
}

pub fn parse_url_meta(url: &str) -> (String, String) {
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return ("-".into(), "-".into());
    }
    let after = match url.find("://") {
        Some(i) => &url[i + 3..],
        None => return ("-".into(), "-".into()),
    };
    let authority = after.split(['/', '?', '#']).next().unwrap_or("");
    let Some(host) = url_hostname(authority) else {
        return ("-".into(), "-".into());
    };
    let host = host.to_ascii_lowercase();
    let host = host.trim_end_matches('.');
    if host.is_empty() {
        return ("-".into(), "-".into());
    }
    let path_part = after.split(['?', '#']).next().unwrap_or("");
    let path = path_part.find('/').map_or("", |i| &path_part[i..]);
    let normalized_host = host.strip_prefix("www.").unwrap_or(host);
    if (normalized_host.starts_with("kemono.") || normalized_host.starts_with("coomer."))
        && let Some((service, ident)) = kemono_service_and_user(path)
    {
        return (service, ident);
    }
    if (host == "pixiv.net" || host.ends_with(".pixiv.net"))
        && let Some(ident) = pixiv_user_id(path)
    {
        return ("pixiv".into(), ident);
    }
    // Host aliases and common subdomains must map to gallery-dl's extractor
    // category, so rate policy, grouping, and statistics match.
    let mut service = "-";
    for (domain, category) in [
        ("x.com", "twitter"),
        ("twitter.com", "twitter"),
        ("reddit.com", "reddit"),
        ("pixiv.net", "pixiv"),
        ("instagram.com", "instagram"),
        ("deviantart.com", "deviantart"),
    ] {
        if host == domain || host.ends_with(&format!(".{domain}")) {
            service = category;
            break;
        }
    }
    if service == "-" {
        service = normalized_host
            .split('.')
            .next()
            .filter(|label| !label.is_empty())
            .unwrap_or("-");
    }
    (service.into(), trailing_numeric_ident(path))
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// `/(\w+)/(?:user|server)/([\w.\-@]+)` (case-insensitive), first match wins.
fn kemono_service_and_user(path: &str) -> Option<(String, String)> {
    let chars: Vec<char> = path.chars().collect();
    for index in 0..chars.len() {
        if chars[index] != '/' {
            continue;
        }
        let mut end = index + 1;
        while end < chars.len() && is_word_char(chars[end]) {
            end += 1;
        }
        if end == index + 1 || chars.get(end) != Some(&'/') {
            continue;
        }
        let service: String = chars[index + 1..end].iter().collect();
        let mut kind_end = end + 1;
        while kind_end < chars.len() && chars[kind_end].is_ascii_alphabetic() {
            kind_end += 1;
        }
        let kind: String = chars[end + 1..kind_end]
            .iter()
            .collect::<String>()
            .to_ascii_lowercase();
        if (kind != "user" && kind != "server") || chars.get(kind_end) != Some(&'/') {
            continue;
        }
        let value_start = kind_end + 1;
        let mut value_end = value_start;
        while value_end < chars.len()
            && (is_word_char(chars[value_end]) || matches!(chars[value_end], '.' | '-' | '@'))
        {
            value_end += 1;
        }
        if value_end == value_start {
            continue;
        }
        let value: String = chars[value_start..value_end].iter().collect();
        return Some((service.to_ascii_lowercase(), value));
    }
    None
}

/// `/users/(\d+)` (case-insensitive).
fn pixiv_user_id(path: &str) -> Option<String> {
    let lower = path.to_ascii_lowercase();
    let position = lower.find("/users/")?;
    let digits: String = path[position + "/users/".len()..]
        .chars()
        .take_while(|c| c.is_numeric())
        .collect();
    (!digits.is_empty()).then_some(digits)
}

/// `/(\d{3,})(?:/.*)?$`: the first slash followed by at least three digits
/// that end the path or are followed by another slash.
fn trailing_numeric_ident(path: &str) -> String {
    let chars: Vec<char> = path.chars().collect();
    for index in 0..chars.len() {
        if chars[index] != '/' {
            continue;
        }
        let start = index + 1;
        let mut end = start;
        while end < chars.len() && chars[end].is_numeric() {
            end += 1;
        }
        if end - start >= 3 && (end == chars.len() || chars[end] == '/') {
            return chars[start..end].iter().collect();
        }
    }
    "-".into()
}

/// Extract the output destination from an argv, preferring gallery-dl's
/// exact `-D/--directory` form over the base `-d/--destination`.
pub fn extract_destination(tokens: &[String]) -> String {
    let tokens = crate::normalize_destination_argv(tokens);
    let mut destination = "-".to_owned();
    let mut exact_directory: Option<String> = None;
    let mut i = 0;
    while i < tokens.len() {
        let token = &tokens[i];
        if token == "--" {
            break;
        }
        // ``-D/--directory`` is gallery-dl's exact-destination form.
        if ["-d", "--destination", "-D", "--directory"].contains(&token.as_str())
            && i + 1 < tokens.len()
        {
            if token == "-D" || token == "--directory" {
                exact_directory = Some(tokens[i + 1].clone());
            } else {
                destination = tokens[i + 1].clone();
            }
            i += 2;
            continue;
        }
        if let Some(value) = ["--destination=", "--directory=", "-d=", "-D="]
            .iter()
            .find_map(|prefix| token.strip_prefix(prefix))
        {
            if token.starts_with("--directory=") || token.starts_with("-D=") {
                exact_directory = Some(value.to_owned());
            } else {
                destination = value.to_owned();
            }
            i += 1;
            continue;
        }
        if (token.starts_with("-d") || token.starts_with("-D"))
            && token.len() > 2
            && !token.starts_with("--")
        {
            if let Some(value) = token.strip_prefix("-D") {
                exact_directory = Some(value.to_owned());
            } else if let Some(value) = token.strip_prefix("-d") {
                destination = value.to_owned();
            }
            i += 1;
            continue;
        }
        if token.starts_with('-') && token != "-" {
            let flag = token.split('=').next().unwrap_or(token);
            let has_equals = token.contains('=');
            if crate::GALLERY_DL_VARIADIC_VALUE_FLAGS.contains(&flag) && !has_equals {
                break;
            }
            let value_count = crate::gallery_dl_option_value_count(flag);
            if value_count > 0 && !has_equals {
                let attached_short = flag.starts_with('-')
                    && !flag.starts_with("--")
                    && flag.chars().count() == 2
                    && token.chars().count() > 2;
                i += if attached_short {
                    value_count - 1
                } else {
                    value_count
                };
            }
        }
        i += 1;
    }
    // gallery-dl applies repeated base-directory values in order, while its
    // exact -D directory takes priority over the base directory in either order.
    exact_directory.unwrap_or(destination)
}

pub fn parse_line(line: &str, tag: &str, notes: &str) -> Option<DownloadJob> {
    let raw = line.trim();
    if raw.is_empty() || raw.starts_with('#') {
        return None;
    }
    let tokens = split_command(raw);
    let command = is_gallery_dl_invocation(&tokens);
    // Destination parsing is useful for full commands and shorthand rows such
    // as ``URL -d folder``; it also prevents a second default destination.
    let dest = extract_destination(&tokens);
    let url = if command {
        // Destination-only rows are editable templates, not runnable jobs.
        if !crate::gallery_dl_command_has_source(&tokens) {
            return None;
        }
        crate::extract_url_from_tokens(&tokens, raw)
    } else {
        let source = if tokens.is_empty() {
            vec![raw.to_owned()]
        } else {
            tokens
        };
        crate::extract_url_from_tokens(&source, raw)
    };
    let (service, ident) = parse_url_meta(&url);
    let mut job = DownloadJob::new(raw, command, url);
    job.service = service;
    job.ident = ident;
    job.dest = dest;
    job.tag = tag.into();
    job.notes = notes.into();
    Some(job)
}

/// Collapse runs of `\r`/`\n` into a single space (Python `re.sub(r"[\r\n]+", " ", ...)`).
fn collapse_line_breaks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_break = false;
    for ch in text.chars() {
        if ch == '\r' || ch == '\n' {
            if !in_break {
                out.push(' ');
                in_break = true;
            }
        } else {
            out.push(ch);
            in_break = false;
        }
    }
    out
}

/// Serialize jobs with sticky tags and per-job notes for text round trips.
pub fn jobs_to_database_text(jobs: &[DownloadJob]) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut last_tag = String::new();
    for job in jobs {
        let tag = collapse_line_breaks(&job.tag).trim().to_owned();
        if tag != last_tag {
            lines.push(if tag.is_empty() {
                "#".to_owned()
            } else {
                format!("# {tag}")
            });
            last_tag = tag;
        }
        if !job.notes.is_empty() {
            let notes = job.notes.split_whitespace().collect::<Vec<_>>().join(" ");
            lines.push(format!("#@notes {notes}"));
        }
        lines.push(job.raw.clone());
    }
    lines.join("\n")
}

/// Normalize one spreadsheet/CSV cell: strip Excel's formula escape, flatten
/// embedded newlines and trim.
fn normalize_cell_value(raw: Option<&str>) -> String {
    let raw = raw.unwrap_or("");
    let value = raw
        .strip_prefix('\'')
        .filter(|unquoted| {
            crate::misc::spreadsheet_formula_prefix(unquoted.trim_start_matches('\''))
        })
        .unwrap_or(raw);
    normalize_literal_cell(value)
}

fn normalize_literal_cell(value: &str) -> String {
    collapse_line_breaks(value).trim().to_owned()
}

/// Normalized columns in an imported record. CSV exports escape formula
/// prefixes, while XLSX string cells and library records store literal text.
pub struct ImportColumns(BTreeMap<String, String>);

impl ImportColumns {
    fn new(row: &BTreeMap<String, String>, normalize: impl Fn(&str) -> String) -> Self {
        Self(
            row.iter()
                .map(|(key, value)| (key.trim().to_lowercase(), normalize(value)))
                .collect(),
        )
    }

    pub fn from_csv(row: &BTreeMap<String, String>) -> Self {
        Self::new(row, |value| normalize_cell_value(Some(value)))
    }

    pub fn from_literal(row: &BTreeMap<String, String>) -> Self {
        Self::new(row, normalize_literal_cell)
    }

    /// Case-insensitive first non-empty value for any of `names`.
    pub fn value(&self, names: &[&str]) -> &str {
        names
            .iter()
            .filter_map(|name| self.0.get(&name.to_lowercase()))
            .find(|value| !value.is_empty())
            .map_or("", String::as_str)
    }

    /// Build a runnable command from the named columns.
    pub fn command(&self) -> Option<String> {
        // Enabled is checked first so disabled CSV/XLSX rows are skipped even when
        // they use a raw command column.
        let enabled = self.value(&["enabled", "enable", "active", "run"]);
        if !enabled.is_empty() && is_false_value(enabled) {
            return None;
        }

        let extra = self.value(&["extra args", "extra_args", "args", "options"]);
        let raw_command = self.value(&[
            "command",
            "gallery-dl command",
            "gallery_dl_command",
            "raw",
            "cmd",
        ]);
        if !raw_command.is_empty() {
            return Some(if extra.is_empty() {
                raw_command.to_owned()
            } else {
                append_extra_args_to_command(raw_command, extra)
            });
        }

        let url = self.value(&["url", "link", "links", "source", "target"]);
        if url.is_empty() {
            return None;
        }

        // The URL column may itself contain a full command; respect it exactly.
        if is_gallery_dl_invocation(&split_command(url)) {
            return Some(if extra.is_empty() {
                url.to_owned()
            } else {
                append_extra_args_to_command(url, extra)
            });
        }

        let dest = self.value(&[
            "destination",
            "folder",
            "output",
            "output_dir",
            "output dir",
        ]);
        let mut parts: Vec<String> = vec!["gallery-dl".to_owned()];
        if !dest.is_empty() {
            parts.push("-d".to_owned());
            parts.push(dest.to_owned());
        }
        parts.push(url.to_owned());
        if !extra.is_empty() {
            parts.extend(split_command(extra));
        }
        Some(
            parts
                .iter()
                .map(|part| quote_arg_for_preview(part))
                .collect::<Vec<_>>()
                .join(" "),
        )
    }
}

/// Case-insensitive first non-empty value from a CSV row.
pub fn row_value(row: &BTreeMap<String, String>, names: &[&str]) -> String {
    ImportColumns::from_csv(row).value(names).to_owned()
}

/// Build a runnable command from CSV columns.
pub fn build_raw_command_from_columns(row: &BTreeMap<String, String>) -> Option<String> {
    ImportColumns::from_csv(row).command()
}

/// CSV reader configuration used by [`csv_rows_first_column_fallback`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CsvDialect {
    pub delimiter: u8,
    pub quote: u8,
    pub double_quote: bool,
    pub escape: Option<u8>,
}

impl CsvDialect {
    pub const fn new(delimiter: u8) -> Self {
        Self {
            delimiter,
            quote: b'"',
            double_quote: true,
            escape: None,
        }
    }
    /// Comma-separated values.
    pub const fn csv() -> Self {
        Self::new(b',')
    }
    /// Tab-separated values.
    pub const fn tsv() -> Self {
        Self::new(b'\t')
    }
}

impl Default for CsvDialect {
    fn default() -> Self {
        Self::csv()
    }
}

pub fn csv_rows_first_column_fallback(
    text: &str,
    dialect: CsvDialect,
    skip_header: bool,
) -> Result<Vec<String>, String> {
    csv_rows_first_column_fallback_with_limits(
        text,
        dialect,
        skip_header,
        MAX_QUEUE_SOURCE_ROWS,
        MAX_COMMAND_LINE_CHARS,
    )
}

fn csv_rows_first_column_fallback_with_limits(
    text: &str,
    dialect: CsvDialect,
    skip_header: bool,
    max_source_rows: usize,
    max_line_chars: usize,
) -> Result<Vec<String>, String> {
    let mut builder = csv::ReaderBuilder::new();
    builder
        .has_headers(false)
        .delimiter(dialect.delimiter)
        .quote(dialect.quote)
        .double_quote(dialect.double_quote)
        .flexible(true);
    if let Some(escape) = dialect.escape {
        builder.escape(Some(escape));
    }
    let mut reader = builder.from_reader(text.as_bytes());
    let mut out = Vec::new();
    for (row_index, record) in reader.records().enumerate() {
        if row_index >= max_source_rows {
            return Err(format!(
                "CSV exceeds the {} source-row safety limit.",
                group_thousands(max_source_rows)
            ));
        }
        let record = record.map_err(|error| error.to_string())?;
        if record
            .iter()
            .any(|value| value.chars().count() > max_line_chars)
        {
            return Err(format!(
                "One CSV cell exceeds the {} KB safety limit.",
                max_line_chars / 1024
            ));
        }
        // Flatten embedded newlines from quoted cells: one entry, one line.
        let first = normalize_cell_value(record.get(0));
        if first.is_empty() || first.starts_with('#') {
            if first.starts_with('#') {
                out.push(first);
            }
            continue;
        }
        if skip_header && row_index == 0 && !looks_like_database_entry(&first) {
            continue;
        }
        out.push(first);
    }
    Ok(out)
}

fn group_thousands(value: usize) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

pub fn parse_text_database(text: &str) -> Result<Vec<DownloadJob>, String> {
    parse_text_database_with_limits(
        text,
        MAX_QUEUE_JOBS,
        MAX_QUEUE_SOURCE_ROWS,
        MAX_COMMAND_LINE_CHARS,
    )
}

fn parse_text_database_with_limits(
    text: &str,
    max_jobs: usize,
    max_source_rows: usize,
    max_line_chars: usize,
) -> Result<Vec<DownloadJob>, String> {
    let mut jobs = Vec::new();
    let mut current_tag = String::new();
    let mut pending_notes = String::new();
    // split_inclusive keeps line endings, like iterating an io.StringIO: the
    // length limits in Python count the newline character as well.
    for (index, line) in text.split_inclusive('\n').enumerate() {
        let row_number = index + 1;
        if row_number > max_source_rows {
            return Err(format!(
                "Queue source exceeds the {} row safety limit. Remove excess comments/disabled rows or split it into smaller sessions.",
                group_thousands(max_source_rows)
            ));
        }
        if line.chars().count() > max_line_chars {
            return Err(format!(
                "One queue row exceeds the {} KB safety limit.",
                max_line_chars / 1024
            ));
        }
        let stripped = line.trim();
        if stripped.is_empty() {
            continue;
        }
        // One-row metadata emitted by CSV/XLSX import and queue rewrites.
        if let Some(notes) = stripped.strip_prefix("#@notes ") {
            pending_notes = notes.trim().to_owned();
            continue;
        }
        if stripped.starts_with('#') {
            current_tag = stripped.trim_start_matches('#').trim().to_owned();
            pending_notes.clear();
            continue;
        }
        if let Some(job) = parse_line(stripped, &current_tag, &pending_notes) {
            jobs.push(job);
            if jobs.len() > max_jobs {
                return Err(format!(
                    "Queue exceeds the {} job safety limit. Split it into smaller sessions.",
                    group_thousands(max_jobs)
                ));
            }
        }
        pending_notes.clear();
    }
    Ok(jobs)
}

pub fn find_exact_duplicate_groups(jobs: &[DownloadJob]) -> Vec<Vec<usize>> {
    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut group_by_key: HashMap<Vec<String>, usize> = HashMap::new();
    for (i, j) in jobs.iter().enumerate() {
        let key = crate::normalized_job_argv(j);
        if let Some(&group_index) = group_by_key.get(&key) {
            groups[group_index].push(i);
        } else {
            group_by_key.insert(key, groups.len());
            groups.push(vec![i]);
        }
    }
    groups.into_iter().filter(|group| group.len() > 1).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(raw: &str, tag: &str, notes: &str) -> DownloadJob {
        let mut job = DownloadJob::new(raw, false, raw);
        job.tag = tag.to_owned();
        job.notes = notes.to_owned();
        job
    }

    fn row(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
        entries
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn detects_domain_alias_and_id() {
        assert_eq!(
            parse_url_meta("https://mobile.twitter.com/a/status/123456"),
            ("twitter".into(), "123456".into())
        );
        assert_eq!(
            parse_url_meta("https://.example.com/12345"),
            ("-".into(), "12345".into())
        );
        assert_eq!(
            parse_url_meta("https://www..example.com/12345"),
            ("-".into(), "12345".into())
        );
    }

    #[test]
    fn malformed_bracketed_hosts_are_rejected() {
        for url in [
            "https://[invalid",
            "https://]invalid",
            "https://a]b[c",
            "https://[x][y]/a",
            "https://[x]/a",
            "https://[]/a",
            "https://[::1]x/a",
        ] {
            assert_eq!(parse_url_meta(url), ("-".into(), "-".into()), "{url}");
        }
        assert_eq!(
            parse_url_meta("https://[::1]:8080/a/123"),
            ("::1".into(), "123".into())
        );
    }

    #[test]
    fn port_and_credentials_do_not_change_the_service() {
        assert_eq!(
            parse_url_meta("https://user:pass@example.com:8080/gallery/111"),
            ("example".into(), "111".into())
        );
    }

    #[test]
    fn kemono_and_pixiv_paths_use_their_own_ids() {
        assert_eq!(
            parse_url_meta("https://coomer.st/OnlyFans/User/NameCase"),
            ("onlyfans".into(), "NameCase".into())
        );
        assert_eq!(
            parse_url_meta("https://kemono.su/discord/server/123456"),
            ("discord".into(), "123456".into())
        );
        assert_eq!(
            parse_url_meta("https://www.pixiv.net/users/222"),
            ("pixiv".into(), "222".into())
        );
        // A nested URL in a query value must never reclassify the target.
        assert_eq!(
            parse_url_meta("https://example.com/gallery/111?next=https://www.pixiv.net/users/222"),
            ("example".into(), "111".into())
        );
    }

    #[test]
    fn ident_is_the_first_qualifying_numeric_segment() {
        assert_eq!(
            parse_url_meta("https://example.com/a/123/456"),
            ("example".into(), "123".into())
        );
        assert_eq!(
            parse_url_meta("https://example.com/a/12/345"),
            ("example".into(), "345".into())
        );
        assert_eq!(
            parse_url_meta("https://example.com/a/123abc/456"),
            ("example".into(), "456".into())
        );
    }

    #[test]
    fn destination_is_extracted() {
        assert_eq!(
            extract_destination(&split_command("gallery-dl -d \"My Dir\" url")),
            "My Dir"
        );
    }

    #[test]
    fn database_text_keeps_sticky_tags_and_notes() {
        let jobs = vec![
            job("https://example.com/a", "Project", "first note"),
            job("https://example.com/b", "Project", ""),
            job("https://example.com/c", "", "second\nnote"),
            job("https://example.com/d", "Other\nTag", ""),
        ];
        assert_eq!(
            jobs_to_database_text(&jobs),
            "# Project\n\
             #@notes first note\n\
             https://example.com/a\n\
             https://example.com/b\n\
             #\n\
             #@notes second note\n\
             https://example.com/c\n\
             # Other Tag\n\
             https://example.com/d"
        );
    }

    #[test]
    fn database_text_round_trips_through_the_parser() {
        let text = "# Project\n#@notes keep me\nhttps://example.com/a\n#\nhttps://example.com/b";
        let jobs = parse_text_database(text).expect("parse");
        let reparsed = parse_text_database(&jobs_to_database_text(&jobs)).expect("reparse");
        assert_eq!(
            reparsed
                .iter()
                .map(|j| (j.url.clone(), j.tag.clone(), j.notes.clone()))
                .collect::<Vec<_>>(),
            jobs.iter()
                .map(|j| (j.url.clone(), j.tag.clone(), j.notes.clone()))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn row_values_are_case_insensitive_and_normalized() {
        let row = row(&[
            ("URL", "  https://example.com/a\n--simulate  "),
            ("enabled", "'\t--simulate"),
        ]);
        assert_eq!(
            row_value(&row, &["url"]),
            "https://example.com/a --simulate"
        );
        assert_eq!(row_value(&row, &["enabled"]), "--simulate");
        assert_eq!(
            row_value(&row, &["missing", "url"]),
            "https://example.com/a --simulate"
        );
        assert_eq!(row_value(&row, &["missing"]), "");
    }

    #[test]
    fn false_boolean_enabled_cell_disables_import_row() {
        assert_eq!(
            build_raw_command_from_columns(&row(&[
                ("url", "https://example.com/a"),
                ("enabled", "false"),
            ])),
            None
        );
        assert!(
            build_raw_command_from_columns(&row(&[
                ("url", "https://example.com/a"),
                ("enabled", "true"),
            ]))
            .is_some()
        );
    }

    #[test]
    fn raw_command_column_wins_over_url() {
        assert_eq!(
            build_raw_command_from_columns(&row(&[
                ("command", "gallery-dl -R 2 https://example.com/a"),
                ("url", "https://example.com/ignored"),
                ("extra args", "--simulate"),
            ])),
            Some("gallery-dl -R 2 https://example.com/a --simulate".to_owned())
        );
    }

    #[test]
    fn url_column_may_contain_a_full_command() {
        assert_eq!(
            build_raw_command_from_columns(&row(&[(
                "url",
                "gallery-dl -d x https://example.com/a"
            ),])),
            Some("gallery-dl -d x https://example.com/a".to_owned())
        );
    }

    #[test]
    fn columns_build_a_command_with_destination_and_extra_args() {
        let command = build_raw_command_from_columns(&row(&[
            ("url", "https://example.com/a"),
            ("destination", "F:/My  Art"),
            ("extra_args", "--range 1-2"),
        ]))
        .expect("command");
        assert_eq!(
            split_command(&command),
            [
                "gallery-dl",
                "-d",
                "F:/My  Art",
                "https://example.com/a",
                "--range",
                "1-2"
            ]
        );
        assert_eq!(
            build_raw_command_from_columns(&row(&[("tag", "only")])),
            None
        );
    }

    #[test]
    fn formula_escape_round_trip_does_not_leave_apostrophe_argument() {
        for value in ["\t--simulate", "\r--simulate"] {
            let command = build_raw_command_from_columns(&row(&[
                ("url", "https://example.com/a"),
                ("extra_args", &sanitize(value)),
            ]))
            .expect("command");
            let argv = split_command(&command);
            assert!(argv.contains(&"--simulate".to_owned()));
            assert!(!argv.contains(&"'".to_owned()));
        }
    }

    fn sanitize(value: &str) -> String {
        crate::sanitize_spreadsheet_cell(value)
    }

    #[test]
    fn csv_fallback_reads_first_column_and_skips_known_header() {
        let text = "url,enabled\nhttps://example.com/a,true\nhttps://example.com/b,false\n";
        assert_eq!(
            csv_rows_first_column_fallback(text, CsvDialect::csv(), true).expect("rows"),
            ["https://example.com/a", "https://example.com/b"]
        );
    }

    #[test]
    fn csv_fallback_flattens_quoted_newlines() {
        let text = "\"https://example.com/a\n--simulate\"\n";
        let rows = csv_rows_first_column_fallback(text, CsvDialect::csv(), false).expect("rows");
        assert_eq!(rows, ["https://example.com/a --simulate"]);
    }

    #[test]
    fn csv_fallback_keeps_comment_rows() {
        let text = "# comment\nhttps://example.com/a\n";
        assert_eq!(
            csv_rows_first_column_fallback(text, CsvDialect::csv(), false).expect("rows"),
            ["# comment", "https://example.com/a"]
        );
    }

    #[test]
    fn tsv_dialect_splits_on_tabs() {
        let text = "https://example.com/a\tignored\n";
        assert_eq!(
            csv_rows_first_column_fallback(text, CsvDialect::tsv(), false).expect("rows"),
            ["https://example.com/a"]
        );
    }

    #[test]
    fn csv_fallback_enforces_limits() {
        let error =
            csv_rows_first_column_fallback_with_limits("a\nb\n", CsvDialect::csv(), false, 1, 1024)
                .expect_err("row limit");
        assert!(error.contains("source-row"));
        let error = csv_rows_first_column_fallback_with_limits(
            "https://example.com/long\n",
            CsvDialect::csv(),
            false,
            100,
            8,
        )
        .expect_err("line limit");
        assert!(error.contains("safety limit"));
        let ignored_cell = csv_rows_first_column_fallback_with_limits(
            "# note,123456789\n",
            CsvDialect::csv(),
            false,
            100,
            8,
        );
        assert!(ignored_cell.is_err());
    }

    #[test]
    fn parses_tagged_queue() {
        let jobs =
            parse_text_database("# Project\n#@notes keep\nhttps://example.com/a").expect("parse");
        assert_eq!(jobs[0].tag, "Project");
        assert_eq!(jobs[0].notes, "keep");
    }

    #[test]
    fn tag_and_notes_reset_after_a_job() {
        let jobs = parse_text_database(
            "# Project\n#@notes First note\nhttps://example.com/a\n#\nhttps://example.com/b",
        )
        .expect("parse");
        assert_eq!(jobs.len(), 2);
        assert_eq!(jobs[1].tag, "");
        assert_eq!(jobs[1].notes, "");
    }

    #[test]
    fn parser_rejects_excess_jobs_and_oversized_rows() {
        let error = parse_text_database_with_limits(
            "https://example.com/a\nhttps://example.com/b\nhttps://example.com/c",
            2,
            MAX_QUEUE_SOURCE_ROWS,
            MAX_COMMAND_LINE_CHARS,
        )
        .expect_err("job limit");
        assert!(error.contains("2 job"));
        let error = parse_text_database_with_limits(
            "https://example.com/a",
            MAX_QUEUE_JOBS,
            MAX_QUEUE_SOURCE_ROWS,
            8,
        )
        .expect_err("line limit");
        assert!(error.contains("safety limit"));
    }

    #[test]
    fn parser_limits_comment_only_source_rows() {
        let error =
            parse_text_database_with_limits("# one\n# two\n# three\n", MAX_QUEUE_JOBS, 2, 1024)
                .expect_err("row limit");
        assert!(error.contains("source exceeds"));
    }

    #[test]
    fn groups_exact_duplicates_only() {
        let jobs = vec![
            job("https://example.com/a", "", ""),
            job("https://example.com/a", "", ""),
            job("https://example.com/a", "tag", ""),
        ];
        assert_eq!(find_exact_duplicate_groups(&jobs), vec![vec![0, 1]]);
    }

    #[test]
    fn duplicate_groups_keep_first_key_order_and_member_order() {
        let jobs = vec![
            job("https://example.com/a", "", ""),
            job("https://example.com/b", "", ""),
            job("gallery-dl https://example.com/a", "", ""),
            job("https://example.com/b", "", ""),
            job("https://example.com/a", "", ""),
        ];
        assert_eq!(
            find_exact_duplicate_groups(&jobs),
            vec![vec![0, 2, 4], vec![1, 3]]
        );
    }

    #[test]
    fn duplicate_identity_normalizes_gallery_dl_prefix_and_query_path() {
        let jobs = vec![
            job("https://example.com/a", "", ""),
            job("gallery-dl https://example.com/a", "", ""),
        ];
        assert_eq!(find_exact_duplicate_groups(&jobs), vec![vec![0, 1]]);
        assert_eq!(
            parse_url_meta("https://example.com?next=/a/123"),
            ("example".into(), "-".into())
        );
        assert_eq!(
            parse_url_meta("https://pixiv.net?next=/users/222"),
            ("pixiv".into(), "-".into())
        );
    }
}
