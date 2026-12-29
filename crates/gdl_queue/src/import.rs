//! Import sources ported from `queue_controller.py`:
//!
//! - `_validate_import_record` / `_validate_import_headers`
//! - `validate_xlsx_archive`
//! - `QueueControllerMixin.read_csv_as_commands` (with a faithful port of
//!   CPython's `csv.Sniffer.sniff`/`has_header`, restricted to the same
//!   `",;\t|"` delimiters; TSV content is detected by the sniffer)
//! - `QueueControllerMixin.read_xlsx_as_commands` (openpyxl replaced by the
//!   `calamine` crate; cell values are converted with Python `str()` /
//!   `value or ""` semantics so boolean `FALSE` enabled cells still read
//!   back as `"False"`)
//! - the suffix dispatch from `QueueControllerMixin.import_file`
//!   (`.xlsx` / `.csv` / everything else as safely-read text)

use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::path::Path;

use calamine::{Data, DataRef, ExcelDateTime, Range, Reader, Xlsx, XlsxError, open_workbook};
use gdl_core::{
    CsvDialect, ImportColumns, MAX_COMMAND_LINE_CHARS, MAX_IMPORT_BYTES, MAX_QUEUE_SOURCE_ROWS,
    csv_rows_first_column_fallback, looks_like_database_entry, parse_text_database,
    read_text_safely,
};

/// Maximum total uncompressed size of an XLSX archive.
pub const MAX_XLSX_UNCOMPRESSED_BYTES: u64 = 128 * 1024 * 1024;
/// Maximum number of members in an XLSX (ZIP) archive.
pub const MAX_XLSX_ARCHIVE_MEMBERS: usize = 4096;
/// Maximum number of columns in an XLSX worksheet.
pub const MAX_XLSX_COLUMNS: usize = 256;
/// Maximum number of cells in an XLSX worksheet.
pub const MAX_XLSX_CELLS: usize = 2_000_000;

/// Column names recognized as a database schema by the CSV/XLSX importers.
pub const KNOWN_IMPORT_HEADERS: &[&str] = &[
    "url",
    "link",
    "links",
    "source",
    "target",
    "destination",
    "folder",
    "output",
    "output_dir",
    "output dir",
    "command",
    "gallery-dl command",
    "gallery_dl_command",
    "raw",
    "cmd",
    "extra args",
    "extra_args",
    "args",
    "options",
    "enabled",
    "enable",
    "active",
    "run",
    "tag",
    "group",
    "label",
    "notes",
    "note",
    "comment",
    "comments",
];

/// Format an integer with `,` thousands separators like Python's
/// f-string `:,` format.
pub fn group_thousands(value: u128) -> String {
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

/// `_validate_import_record`: reject oversized import sources while they
/// are still being streamed. `values` are the already stringified cell
/// values (Python applies `str(value or "")` to each).
pub fn validate_import_record(row_number: usize, values: &[String]) -> Result<(), String> {
    if row_number > MAX_QUEUE_SOURCE_ROWS {
        return Err(format!(
            "Import exceeds the {} source-row safety limit. Split it into smaller files.",
            group_thousands(MAX_QUEUE_SOURCE_ROWS as u128)
        ));
    }
    for value in values {
        if value.chars().count() > MAX_COMMAND_LINE_CHARS {
            return Err(format!(
                "One imported cell exceeds the {} KB safety limit.",
                MAX_COMMAND_LINE_CHARS / 1024
            ));
        }
    }
    Ok(())
}

/// `_validate_import_headers`: a duplicate name would silently overwrite a
/// previous source column.
pub fn validate_import_headers(headers: &[String]) -> Result<(), String> {
    let mut seen: HashSet<String> = HashSet::new();
    for header in headers {
        let name = header.trim().to_lowercase();
        if name.is_empty() {
            continue;
        }
        if !seen.insert(name.clone()) {
            return Err(format!(
                "Duplicate import column: {name}. Use unique column names."
            ));
        }
    }
    Ok(())
}

/// `validate_xlsx_archive`: reject malformed or expansion-heavy XLSX
/// archives before parsing them.
pub fn validate_xlsx_archive(path: &Path) -> Result<(), String> {
    let file = File::open(path).map_err(|error| format!("Invalid XLSX/ZIP file: {error}"))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|error| format!("Invalid XLSX/ZIP file: {error}"))?;
    let members = archive.len();
    if members > MAX_XLSX_ARCHIVE_MEMBERS {
        return Err(format!(
            "XLSX contains too many archive members ({members} > {MAX_XLSX_ARCHIVE_MEMBERS})."
        ));
    }
    let mut expanded_size: u128 = 0;
    for index in 0..members {
        let member = archive
            .by_index(index)
            .map_err(|error| format!("Invalid XLSX/ZIP file: {error}"))?;
        expanded_size += u128::from(member.size());
    }
    if expanded_size > u128::from(MAX_XLSX_UNCOMPRESSED_BYTES) {
        return Err(format!(
            "XLSX expands beyond the safety limit ({} MB > {} MB).",
            expanded_size / (1024 * 1024),
            u128::from(MAX_XLSX_UNCOMPRESSED_BYTES) / (1024 * 1024)
        ));
    }
    Ok(())
}

/// Calamine exposes worksheet names in order but does not expose the OOXML
/// workbookView `activeTab` value, so read that index directly from workbook.xml.
fn xlsx_active_sheet_index(path: &Path) -> usize {
    use std::io::Read;
    let Ok(file) = File::open(path) else {
        return 0;
    };
    let Ok(mut archive) = zip::ZipArchive::new(file) else {
        return 0;
    };
    let Ok(mut workbook) = archive.by_name("xl/workbook.xml") else {
        return 0;
    };
    let mut xml = String::new();
    if workbook.read_to_string(&mut xml).is_err() {
        return 0;
    }
    let Some(view) = xml
        .split("<workbookView")
        .nth(1)
        .and_then(|tail| tail.split('>').next())
    else {
        return 0;
    };
    let Some(value) = view.split("activeTab=").nth(1) else {
        return 0;
    };
    let digits: String = value
        .chars()
        .skip_while(|c| *c == '\'' || *c == '"')
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse::<usize>().unwrap_or(0)
}

// ---------------------------------------------------------------------------
// csv.Sniffer port
// ---------------------------------------------------------------------------

/// A sniffed CSV dialect: the `gdl_core` reader configuration plus Python's
/// `skipinitialspace` flag (kept for parity; downstream normalization makes
/// it a no-op here exactly as in Python).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SniffedDialect {
    pub dialect: CsvDialect,
    pub skip_initial_space: bool,
}

const EXCEL_DIALECT: SniffedDialect = SniffedDialect {
    dialect: CsvDialect::csv(),
    skip_initial_space: false,
};

fn csv_reader(text: &str, dialect: CsvDialect) -> csv::Reader<&[u8]> {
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
    builder.from_reader(text.as_bytes())
}

type QuoteVotes = Vec<(char, usize)>;

fn bump_vote(votes: &mut QuoteVotes, key: char) {
    if let Some((_, count)) = votes.iter_mut().find(|(existing, _)| *existing == key) {
        *count += 1;
    } else {
        votes.push((key, 1));
    }
}

fn first_max(votes: &QuoteVotes) -> Option<char> {
    let mut best: Option<(char, usize)> = None;
    for &(key, count) in votes {
        if best.is_none_or(|(_, best_count)| count > best_count) {
            best = Some((key, count));
        }
    }
    best.map(|(key, _)| key)
}

/// CPython `Sniffer._guess_quote_and_delimiter`.
fn guess_quote_and_delimiter(
    data: &str,
    delimiters: Option<&[char]>,
) -> (String, bool, Option<char>, bool) {
    const PATTERNS: &[&str] = &[
        r#"(?P<delim>[^\w\n\"'])(?P<space> ?)(?P<quote>[\"']).*?(?P=quote)(?P=delim)"#,
        r#"(?:^|\n)(?P<quote>[\"']).*?(?P=quote)(?P<delim>[^\w\n\"'])(?P<space> ?)"#,
        r#"(?P<delim>[^\w\n\"'])(?P<space> ?)(?P<quote>[\"']).*?(?P=quote)(?:$|\n)"#,
        r#"(?:^|\n)(?P<quote>[\"']).*?(?P=quote)(?:$|\n)"#,
    ];
    let mut quotes: QuoteVotes = Vec::new();
    let mut delims: QuoteVotes = Vec::new();
    let mut spaces = 0_usize;
    let mut matched_any = false;
    for pattern in PATTERNS {
        let Ok(regex) = fancy_regex::Regex::new(&format!("(?sm){pattern}")) else {
            continue;
        };
        let mut found = false;
        for matched in regex.captures_iter(data) {
            let Ok(captures) = matched else {
                continue;
            };
            found = true;
            if let Some(quote) = captures.name("quote")
                && let Some(ch) = quote.as_str().chars().next()
                && ch != '\0'
            {
                bump_vote(&mut quotes, ch);
            }
            if let Some(delim) = captures.name("delim")
                && let Some(ch) = delim.as_str().chars().next()
                && delimiters.is_none_or(|allowed| allowed.contains(&ch))
            {
                bump_vote(&mut delims, ch);
            }
            if let Some(space) = captures.name("space")
                && !space.as_str().is_empty()
            {
                spaces += 1;
            }
        }
        if found {
            matched_any = true;
            break;
        }
    }
    if !matched_any {
        return (String::new(), false, None, false);
    }
    let quotechar = first_max(&quotes).map_or_else(String::new, |ch| ch.to_string());
    let (delimiter, skip_initial_space) = if let Some(delim) = first_max(&delims) {
        let skip = delims
            .iter()
            .find(|(key, _)| *key == delim)
            .map_or(0, |(_, count)| *count)
            == spaces;
        // A newline delimiter almost certainly means single-column data.
        if delim == '\n' {
            (None, skip)
        } else {
            (Some(delim), skip)
        }
    } else {
        (None, false)
    };
    let delim_text = delimiter.map_or_else(String::new, |ch| ch.to_string());
    // The exact Python doublequote probe (see CPython): an extra quote
    // between delimiters means doubled quotes are in use.
    let dq_pattern = format!(
        r"(?m)(({d})|^)\W*{q}[^{d}\n]*{q}[^{d}\n]*{q}\W*((?:{d})|$)",
        d = fancy_regex::escape(&delim_text),
        q = fancy_regex::escape(&quotechar),
    );
    let doublequote = fancy_regex::Regex::new(&dq_pattern)
        .is_ok_and(|regex| regex.is_match(data).unwrap_or(false));
    (quotechar, doublequote, delimiter, skip_initial_space)
}

/// CPython `Sniffer._guess_delimiter` restricted to `candidates`
/// (all 7-bit ASCII when `candidates` is `None`).
fn guess_delimiter(data: &str, delimiters: Option<&[char]>) -> (Option<char>, bool) {
    let lines: Vec<&str> = data.split('\n').filter(|line| !line.is_empty()).collect();
    let chunk_length = lines.len().min(10);
    if chunk_length == 0 {
        return (None, false);
    }
    // charFrequency[c] = [(frequency, rows-with-that-frequency), ...] in
    // first-seen frequency order, following CPython's dict ordering.
    let candidates: Vec<char> = match delimiters {
        Some(allowed) => {
            let mut sorted = allowed.to_vec();
            sorted.sort_unstable();
            sorted.dedup();
            sorted
        }
        None => (0_u32..127).filter_map(char::from_u32).collect(),
    };
    // CPython counts every ASCII char; when restricted to delimiter
    // candidates only those can ever be selected, so counting just the
    // candidates is equivalent.
    let mut char_frequency: Vec<(char, Vec<(usize, usize)>)> =
        candidates.iter().map(|ch| (*ch, Vec::new())).collect();
    let mut modes: Vec<(char, (usize, i64))> = Vec::new();
    let mut delims: Vec<(char, (usize, i64))> = Vec::new();
    let mut start = 0_usize;
    let mut end = chunk_length;
    let mut iteration = 0_usize;
    while start < lines.len() {
        iteration += 1;
        // Python slices clamp at the end (`lines[start:end]`); Rust would
        // panic, e.g. on an 11-19 line file whose second window overshoots.
        let chunk_end = end.min(lines.len());
        for line in &lines[start..chunk_end] {
            for (ch, meta) in &mut char_frequency {
                let frequency = line.matches(*ch).count();
                if let Some((_, count)) = meta.iter_mut().find(|(freq, _)| *freq == frequency) {
                    *count += 1;
                } else {
                    meta.push((frequency, 1));
                }
            }
        }
        for (ch, meta) in &char_frequency {
            let items = meta.clone();
            if items.len() == 1 && items[0].0 == 0 {
                continue;
            }
            let mode = if items.len() > 1 {
                let (mode_freq, mode_count) =
                    items.iter().fold(
                        items[0],
                        |best, item| {
                            if item.1 > best.1 { *item } else { best }
                        },
                    );
                let others: i64 = items
                    .iter()
                    .filter(|(freq, _)| *freq != mode_freq)
                    .map(|(_, count)| *count as i64)
                    .sum();
                (mode_freq, mode_count as i64 - others)
            } else {
                (items[0].0, items[0].1 as i64)
            };
            if let Some(existing) = modes.iter_mut().find(|(key, _)| key == ch) {
                existing.1 = mode;
            } else {
                modes.push((*ch, mode));
            }
        }
        let total = (chunk_length * iteration).min(lines.len()) as f64;
        let mut consistency = 1.0_f64;
        while delims.is_empty() && consistency >= 0.9 {
            for &(ch, (mode_freq, adjusted)) in &modes {
                if mode_freq > 0
                    && adjusted > 0
                    && (adjusted as f64 / total) >= consistency
                    && delimiters.is_none_or(|allowed| allowed.contains(&ch))
                    && !delims.iter().any(|(key, _)| *key == ch)
                {
                    delims.push((ch, (mode_freq, adjusted)));
                }
            }
            consistency -= 0.01;
        }
        if delims.len() == 1 {
            let delim = delims[0].0;
            let skip =
                lines[0].matches(delim).count() == lines[0].matches(&format!("{delim} ")).count();
            return (Some(delim), skip);
        }
        start = end;
        end += chunk_length;
    }
    if delims.is_empty() {
        return (None, false);
    }
    if delims.len() > 1 {
        for preferred in [',', '\t', ';', ' ', ':'] {
            if delims.iter().any(|(ch, _)| *ch == preferred) {
                let skip = lines[0].matches(preferred).count()
                    == lines[0].matches(&format!("{preferred} ")).count();
                return (Some(preferred), skip);
            }
        }
    }
    let mut sorted = delims.clone();
    sorted.sort();
    let delim = sorted.last().map_or(',', |(ch, _)| *ch);
    let skip = lines[0].matches(delim).count() == lines[0].matches(&format!("{delim} ")).count();
    (Some(delim), skip)
}

/// CPython `Sniffer.sniff` for the given delimiter restriction.
fn sniff_dialect(sample: &str, delimiters: Option<&[char]>) -> Result<SniffedDialect, String> {
    let (quotechar, doublequote, mut delimiter, mut skip) =
        guess_quote_and_delimiter(sample, delimiters);
    if delimiter.is_none() {
        let (guessed, skip_guess) = guess_delimiter(sample, delimiters);
        delimiter = guessed;
        skip = skip_guess;
    }
    let Some(delimiter) = delimiter else {
        return Err("Could not determine delimiter".to_owned());
    };
    let quote = if quotechar.is_empty() {
        b'"'
    } else {
        quotechar.as_bytes().first().copied().unwrap_or(b'"')
    };
    let delimiter_byte = u8::try_from(delimiter as u32)
        .ok()
        .filter(|_| delimiter.is_ascii())
        .ok_or_else(|| "Could not determine delimiter".to_owned())?;
    Ok(SniffedDialect {
        dialect: CsvDialect {
            delimiter: delimiter_byte,
            quote,
            double_quote: doublequote,
            escape: None,
        },
        skip_initial_space: skip,
    })
}

/// Sniff a sample with the queue importer's `",;\t|"` restriction.
pub fn sniff_csv_dialect(sample: &str) -> Result<SniffedDialect, String> {
    sniff_dialect(sample, Some(&[',', ';', '\t', '|']))
}

/// Whether `text` parses as a Python complex number (used by the
/// `has_header` vote). Covers real, imaginary and `a+bj` forms plus
/// `inf`/`infinity`/`nan`, matching `complex()` for ordinary inputs.
fn is_complex_like(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    fn parses(value: &str) -> bool {
        let value = value.trim();
        !value.is_empty() && value.parse::<f64>().is_ok()
    }
    if parses(trimmed) {
        return true;
    }
    let lower = trimmed.to_lowercase();
    let Some(body) = lower.strip_suffix('j') else {
        return false;
    };
    if parses(body) {
        return true;
    }
    // a+bj / a-bj form: split at the last sign that is not an exponent sign.
    let bytes = body.as_bytes();
    for index in (1..bytes.len()).rev() {
        if (bytes[index] == b'+' || bytes[index] == b'-')
            && !matches!(bytes[index - 1], b'e' | b'E')
            && parses(&body[..index])
            && parses(&body[index..])
        {
            return true;
        }
    }
    false
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ColumnType {
    Unset,
    Length(usize),
    Complex,
    Removed,
}

/// CPython `Sniffer.has_header`: type/length voting over the rows after
/// the first. Sniffing errors propagate so the caller can apply Python's
/// `except csv.Error: has_header = True` fallback.
pub fn csv_has_header(sample: &str) -> Result<bool, String> {
    let sniffed = sniff_dialect(sample, None)?;
    delimited_has_header(sample, sniffed.dialect)
}

fn delimited_has_header(sample: &str, dialect: CsvDialect) -> Result<bool, String> {
    let mut reader = csv_reader(sample, dialect);
    let mut records = reader.records();
    let Some(header_record) = records.next() else {
        return Ok(false);
    };
    let header = header_record.map_err(|error| error.to_string())?;
    let columns = header.len();
    let mut column_types = vec![ColumnType::Unset; columns];
    // CPython checks `checked > 20` (incremented per row) before each row,
    // i.e. it examines at most the first 21 data rows.
    for (checked, record) in records.enumerate() {
        if checked > 20 {
            break;
        }
        let Ok(row) = record else {
            continue;
        };
        if row.len() != columns {
            continue;
        }
        for (index, state) in column_types.iter_mut().enumerate() {
            let cell = row.get(index).unwrap_or("");
            let this_type = if is_complex_like(cell) {
                ColumnType::Complex
            } else {
                ColumnType::Length(cell.chars().count())
            };
            match *state {
                ColumnType::Unset => *state = this_type,
                ColumnType::Removed => {}
                ColumnType::Length(_) | ColumnType::Complex => {
                    if *state != this_type {
                        *state = ColumnType::Removed;
                    }
                }
            }
        }
    }
    let mut votes: i64 = 0;
    for (index, state) in column_types.iter().enumerate() {
        let cell = header.get(index).unwrap_or("");
        match *state {
            ColumnType::Removed => {}
            ColumnType::Length(length) => {
                if cell.chars().count() != length {
                    votes += 1;
                } else {
                    votes -= 1;
                }
            }
            ColumnType::Complex => {
                if is_complex_like(cell) {
                    votes -= 1;
                } else {
                    votes += 1;
                }
            }
            // CPython: columnType is still None; complex(header) raises
            // TypeError, which counts as a header vote.
            ColumnType::Unset => votes += 1,
        }
    }
    Ok(votes > 0)
}

// ---------------------------------------------------------------------------
// CSV import
// ---------------------------------------------------------------------------

/// `QueueControllerMixin.read_csv_as_commands` for file contents.
pub fn read_csv_as_commands_from_text(text: &str) -> Result<String, String> {
    read_delimited_as_commands(text, None)
}

fn read_delimited_as_commands(text: &str, dialect: Option<CsvDialect>) -> Result<String, String> {
    if text.trim().is_empty() {
        return Ok(String::new());
    }
    let sample: String = text.chars().take(4096).collect();
    let (dialect, has_header) = match dialect {
        Some(dialect) => (dialect, delimited_has_header(&sample, dialect)),
        None => (
            sniff_csv_dialect(&sample).unwrap_or(EXCEL_DIALECT).dialect,
            csv_has_header(&sample),
        ),
    };
    // csv.reader first row + explicit known-header override.
    let first_row: Vec<String> = {
        let mut reader = csv_reader(text, dialect);
        match reader.records().next() {
            Some(Ok(record)) => record.iter().map(ToOwned::to_owned).collect(),
            _ => Vec::new(),
        }
    };
    let explicit_header: HashSet<String> = first_row
        .iter()
        .map(|value| value.trim().to_lowercase())
        .collect();
    let has_header = has_header.unwrap_or(true)
        || explicit_header
            .iter()
            .any(|name| KNOWN_IMPORT_HEADERS.contains(&name.as_str()));

    let mut output = String::new();
    let mut recognized_schema = false;
    if has_header {
        let mut reader = csv_reader(text, dialect);
        let mut records = reader.records();
        let fieldnames_raw: Vec<String> = match records.next() {
            Some(Ok(record)) => record.iter().map(ToOwned::to_owned).collect(),
            Some(Err(error)) => return Err(error.to_string()),
            None => Vec::new(),
        };
        let fieldnames: Vec<String> = fieldnames_raw
            .iter()
            .map(|header| header.trim().to_lowercase())
            .collect();
        validate_import_record(1, &fieldnames_raw)?;
        if fieldnames
            .iter()
            .any(|name| KNOWN_IMPORT_HEADERS.contains(&name.as_str()))
        {
            validate_import_headers(&fieldnames)?;
            recognized_schema = true;
            let mut current_tag = String::new();
            for (offset, record) in records.enumerate() {
                let row_number = offset + 2;
                let record = record.map_err(|error| error.to_string())?;
                let values: Vec<String> = record.iter().map(ToOwned::to_owned).collect();
                validate_import_record(row_number, &values)?;
                let mut normalized_row: BTreeMap<String, String> = BTreeMap::new();
                for (index, header) in fieldnames_raw.iter().enumerate() {
                    // DictReader: missing fields become None -> "" and a
                    // repeated column overwrites the earlier one.
                    normalized_row
                        .insert(header.clone(), record.get(index).unwrap_or("").to_owned());
                }
                append_import_columns(
                    ImportColumns::from_csv(&normalized_row),
                    &mut current_tag,
                    &mut output,
                )?;
            }
        } else {
            output = csv_rows_first_column_fallback(text, dialect, true)?.join("\n");
        }
    } else {
        output = csv_rows_first_column_fallback(text, dialect, false)?.join("\n");
    }

    if output.is_empty() && !recognized_schema {
        // Last safe fallback: non-empty, non-comment raw lines.
        let mut fallback: Vec<String> = Vec::new();
        for (index, line) in text.split_inclusive('\n').enumerate() {
            validate_import_record(index + 1, &[line.to_owned()])?;
            let stripped = line.trim();
            if !stripped.is_empty() && !stripped.starts_with('#') {
                fallback.push(stripped.to_owned());
            }
        }
        return Ok(fallback.join("\n"));
    }
    Ok(output)
}

/// `QueueControllerMixin.read_csv_as_commands(path)`.
pub fn read_csv_as_commands(path: &Path) -> Result<String, String> {
    let text = read_text_safely(path)?;
    read_csv_as_commands_from_text(&text)
}

fn append_import_columns(
    columns: ImportColumns,
    current_tag: &mut String,
    output: &mut String,
) -> Result<(), String> {
    let Some(command) = columns.command() else {
        return Ok(());
    };
    let tag = columns.value(&["tag", "group", "label"]);
    if tag != current_tag.as_str() {
        if tag.is_empty() {
            push_import_line(output, "#", MAX_IMPORT_BYTES as usize)?;
        } else {
            push_import_line(output, &format!("# {tag}"), MAX_IMPORT_BYTES as usize)?;
        }
        tag.clone_into(current_tag);
    }
    let notes = columns.value(&["notes", "note", "comment", "comments"]);
    if !notes.is_empty() {
        push_import_line(
            output,
            &format!("#@notes {notes}"),
            MAX_IMPORT_BYTES as usize,
        )?;
    }
    push_import_line(output, &command, MAX_IMPORT_BYTES as usize)
}

fn push_import_line(output: &mut String, line: &str, max_bytes: usize) -> Result<(), String> {
    let separator = usize::from(!output.is_empty());
    if line.len().saturating_add(separator) > max_bytes.saturating_sub(output.len()) {
        return Err(
            "The converted spreadsheet exceeds the queue size limit. Split it into smaller files."
                .to_owned(),
        );
    }
    if separator != 0 {
        output.push('\n');
    }
    output.push_str(line);
    Ok(())
}

// ---------------------------------------------------------------------------
// XLSX import
// ---------------------------------------------------------------------------

/// Python `repr(float)` for spreadsheet numeric cells.
fn python_float_repr(value: f64) -> String {
    if value.is_nan() {
        return "nan".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 { "inf" } else { "-inf" }.to_owned();
    }
    let rendered = format!("{value:?}");
    if let Some((mantissa, exponent)) = rendered.split_once(['e', 'E']) {
        let exponent: i32 = exponent.parse().unwrap_or(0);
        format!("{mantissa}e{exponent:+03}")
    } else if rendered.contains('.') {
        rendered
    } else {
        format!("{rendered}.0")
    }
}

/// Python `str()` of an openpyxl cell value. Excel stores numbers
/// without a trailing `.0`, and openpyxl therefore returns an `int` for
/// integral values (`0`, `1`, ...); calamine reports them as `Float`, so
/// integral floats in the exact-integer range render as integers to
/// match (`"0"` in an enabled column must stay falsy).
fn python_str_value(cell: &Data) -> String {
    match cell {
        Data::Empty => String::new(),
        Data::String(text) => text.clone(),
        Data::Int(value) => value.to_string(),
        Data::Float(value) => {
            if value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_991.0 {
                format!("{}", *value as i64)
            } else {
                python_float_repr(*value)
            }
        }
        Data::Bool(value) => if *value { "True" } else { "False" }.to_owned(),
        Data::DateTime(moment) => python_datetime_str(*moment),
        Data::DateTimeIso(text) | Data::DurationIso(text) => text.clone(),
        Data::Error(error) => error.to_string(),
    }
}

/// Python `str(value or "")`: falsy values (`None`, `False`, `0`, `0.0`,
/// `""`) become the empty string.
fn python_or_empty_str(cell: &Data) -> String {
    match cell {
        Data::Empty => String::new(),
        Data::Bool(false) => String::new(),
        Data::Int(0) => String::new(),
        Data::Float(value) if *value == 0.0 => String::new(),
        Data::String(text) => text.clone(),
        other => python_str_value(other),
    }
}

fn python_datetime_str(moment: ExcelDateTime) -> String {
    if moment.is_duration() {
        let total_ms = (moment.as_f64() * 86_400_000.0).round();
        let total_ms = if total_ms.is_finite() && total_ms > 0.0 {
            total_ms as i64
        } else {
            0
        };
        let seconds = total_ms / 1_000;
        format!(
            "{:02}:{:02}:{:02}",
            seconds / 3600,
            (seconds % 3600) / 60,
            seconds % 60
        )
    } else {
        let (year, month, day, hour, minute, second, milli) = moment.to_ymd_hms_milli();
        let mut text = format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}");
        if milli > 0 {
            text.push_str(&format!(".{:06}", u32::from(milli) * 1_000));
        }
        text
    }
}

fn row_first_command(values: &[Data]) -> String {
    let Some(first) = values.first() else {
        return String::new();
    };
    let row = BTreeMap::from([("command".to_owned(), python_str_value(first))]);
    ImportColumns::from_literal(&row)
        .value(&["command"])
        .to_owned()
}

/// `QueueControllerMixin.read_xlsx_as_commands(path)` with calamine in
/// place of openpyxl. The active worksheet is read from `A1` to
/// the last used cell, mirroring openpyxl's `iter_rows(values_only=True)`
/// padding.
pub fn read_xlsx_as_commands(path: &Path) -> Result<String, String> {
    let xlsx_size = std::fs::metadata(path).map_or(0, |meta| meta.len());
    if xlsx_size > MAX_IMPORT_BYTES {
        return Err(format!(
            "XLSX is too large to import ({} MB > {} MB limit).",
            xlsx_size / (1024 * 1024),
            MAX_IMPORT_BYTES / (1024 * 1024)
        ));
    }
    validate_xlsx_archive(path)?;
    let mut workbook: Xlsx<std::io::BufReader<File>> =
        open_workbook::<Xlsx<std::io::BufReader<File>>, _>(path)
            .map_err(|error| error.to_string())?;
    let sheet_names = workbook.sheet_names();
    let active_index = xlsx_active_sheet_index(path);
    let Some(sheet_name) = sheet_names
        .get(active_index)
        .or_else(|| sheet_names.first())
    else {
        return Err("XLSX workbook has no active worksheet".to_owned());
    };
    let mut reader = match workbook.worksheet_cells_reader(sheet_name) {
        Ok(reader) => reader,
        Err(XlsxError::NotAWorksheet(_)) => {
            return Err("The active XLSX sheet does not contain worksheet cells. Select a data sheet and save the workbook before importing.".to_owned());
        }
        Err(error) => return Err(error.to_string()),
    };
    let mut cells = Vec::new();
    let (mut row_count, mut column_count) = (0, 0);
    while let Some(cell) = reader.next_cell().map_err(|error| error.to_string())? {
        if matches!(cell.get_value(), DataRef::Empty) {
            continue;
        }
        let (row, column) = cell.get_position();
        row_count = row_count.max(u64::from(row) + 1);
        column_count = column_count.max(u64::from(column) + 1);
        if row_count > MAX_QUEUE_SOURCE_ROWS as u64 {
            return Err(format!(
                "Import exceeds the {} source-row safety limit. Split it into smaller files.",
                group_thousands(MAX_QUEUE_SOURCE_ROWS as u128)
            ));
        }
        if column_count > MAX_XLSX_COLUMNS as u64
            || row_count * column_count > MAX_XLSX_CELLS as u64
            || cells.len() >= MAX_XLSX_CELLS
        {
            return Err(format!(
                "XLSX worksheet dimensions exceed the safety limit ({} rows x {} columns).",
                group_thousands(row_count as u128),
                group_thousands(column_count as u128)
            ));
        }
        cells.push(cell);
    }
    if cells.is_empty() {
        return Ok(String::new());
    }
    // Validate coordinates before constructing a dense range. Convert string
    // references to owned values for only the row being processed.
    let range = Range::from_sparse(cells).map_err(|error| error.to_string())?;
    let mut rows = (0..row_count as u32).map(|row| {
        (0..column_count as u32)
            .map(|column| {
                range
                    .get_value((row, column))
                    .cloned()
                    .map(Data::from)
                    .unwrap_or_default()
            })
            .collect::<Vec<_>>()
    });
    let Some(header_values) = rows.next() else {
        return Ok(String::new());
    };
    let headers: Vec<String> = header_values
        .iter()
        .map(|cell| python_or_empty_str(cell).trim().to_owned())
        .collect();
    validate_import_record(1, &headers)?;
    let header_set: HashSet<String> = headers.iter().map(|header| header.to_lowercase()).collect();
    let mut output = String::new();
    if header_set
        .iter()
        .any(|name| KNOWN_IMPORT_HEADERS.contains(&name.as_str()))
    {
        validate_import_headers(&headers)?;
        let mut current_tag = String::new();
        for (offset, values) in rows.enumerate() {
            let row_number = offset + 2;
            let validation: Vec<String> = values.iter().map(python_or_empty_str).collect();
            validate_import_record(row_number, &validation)?;
            if values.is_empty() {
                continue;
            }
            // Preserve falsey spreadsheet values: FALSE must stay "False"
            // so the enabled-column check can skip the row.
            let mut row: BTreeMap<String, String> = BTreeMap::new();
            for index in 0..headers.len().min(values.len()) {
                row.insert(
                    headers[index].clone(),
                    python_str_value(&values[index]).trim().to_owned(),
                );
            }
            append_import_columns(
                ImportColumns::from_literal(&row),
                &mut current_tag,
                &mut output,
            )?;
        }
    } else {
        let first_header = row_first_command(&header_values);
        if looks_like_database_entry(&first_header) || first_header.starts_with('#') {
            push_import_line(&mut output, &first_header, MAX_IMPORT_BYTES as usize)?;
        }
        for (offset, values) in rows.enumerate() {
            let row_number = offset + 2;
            let validation: Vec<String> = values.iter().map(python_or_empty_str).collect();
            validate_import_record(row_number, &validation)?;
            if !values.is_empty() {
                let first = row_first_command(&values);
                if !first.is_empty() {
                    push_import_line(&mut output, &first, MAX_IMPORT_BYTES as usize)?;
                }
            }
        }
    }
    Ok(output)
}

/// Dispatch structured spreadsheet formats before falling back to plain text.
pub fn read_import_as_commands(path: &Path) -> Result<String, String> {
    let suffix = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    match suffix.as_deref() {
        Some("xlsx") => read_xlsx_as_commands(path),
        Some("csv") => read_csv_as_commands(path),
        Some("tsv") => {
            read_delimited_as_commands(&read_text_safely(path)?, Some(CsvDialect::tsv()))
        }
        _ => read_text_safely(path),
    }
}

/// Validate import text the way `import_file` does before handing it to
/// the editor (`parse_text_database`).
pub fn validate_import_text(text: &str) -> Result<(), String> {
    parse_text_database(text).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gdl_core::parse_text_database;
    use std::io::Write as _;
    use std::path::PathBuf;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "gdl-queue-import-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn jobs_of(text: &str) -> Vec<gdl_core::DownloadJob> {
        parse_text_database(text).expect("parse")
    }

    #[test]
    fn import_record_limits_match_python_messages() {
        assert!(validate_import_record(1, &["x".to_owned()]).is_ok());
        let error = validate_import_record(MAX_QUEUE_SOURCE_ROWS + 1, &[]).expect_err("row limit");
        assert_eq!(
            error,
            "Import exceeds the 80,000 source-row safety limit. Split it into smaller files."
        );
        let long = "x".repeat(MAX_COMMAND_LINE_CHARS + 1);
        let error = validate_import_record(2, &[long]).expect_err("cell limit");
        assert_eq!(error, "One imported cell exceeds the 64 KB safety limit.");
        // Exactly at the limits passes.
        let exact = "x".repeat(MAX_COMMAND_LINE_CHARS);
        assert!(validate_import_record(MAX_QUEUE_SOURCE_ROWS, &[exact]).is_ok());
    }

    #[test]
    fn import_headers_reject_duplicates_case_insensitively() {
        assert!(validate_import_headers(&["url".into(), "enabled".into()]).is_ok());
        assert!(validate_import_headers(&["".into(), " ".into()]).is_ok());
        let error =
            validate_import_headers(&["url".into(), " URL ".into()]).expect_err("duplicate");
        assert_eq!(
            error,
            "Duplicate import column: url. Use unique column names."
        );
    }

    #[test]
    fn sniffer_detects_common_delimiters() {
        let cases = [
            ("url,enabled\nhttps://a,true\n", b','),
            ("url;enabled\nhttps://a;true\n", b';'),
            ("https://a\tignored\nhttps://b\tfoo\n", b'\t'),
            ("a|b\n1|2\n", b'|'),
        ];
        for (sample, expected) in cases {
            let sniffed = sniff_csv_dialect(sample).expect("sniff");
            assert_eq!(sniffed.dialect.delimiter, expected, "sample: {sample:?}");
        }
        // A single quoted command column has no candidate delimiter.
        assert!(sniff_csv_dialect("\"gallery-dl -d \"\"D:/X\"\" https://a\"\r\n").is_err());
        assert!(sniff_csv_dialect("https://example.com/a\nhttps://example.com/b\n").is_err());
    }

    #[test]
    fn sniffer_does_not_panic_on_partial_second_chunk() {
        // Python slices clamp at the end; an 11-19 line sample made the
        // second 10-line window overshoot and panicked in Rust.
        for count in [11_usize, 15, 19, 21, 29] {
            let sample: String = (1..=count)
                .map(|index| format!("www.example.com/a{index}\n"))
                .collect();
            let _ = sniff_csv_dialect(&sample);
            let _ = csv_has_header(&sample);
        }
    }

    #[test]
    fn sniffer_detects_single_quoted_cells() {
        let sample = "'url','enabled'\n'https://a','true'\n'https://b','false'\n";
        let sniffed = sniff_csv_dialect(sample).expect("sniff");
        assert_eq!(sniffed.dialect.delimiter, b',');
        assert_eq!(sniffed.dialect.quote, b'\'');
    }

    #[test]
    fn has_header_voting_matches_python() {
        assert!(csv_has_header("url,enabled\nhttps://a,true\nhttps://b,false\n").expect("h"));
        assert!(csv_has_header("url;enabled\nhttps://a;true\n").expect("h"));
        assert!(csv_has_header("a|b\n1|2\n").expect("h"));
        assert!(!csv_has_header("https://a\tignored\nhttps://b\tfoo\n").expect("h"));
        assert!(
            !csv_has_header("https://example.com/alpha,yes\nhttps://example.com/beta,yes\n")
                .expect("h")
        );
    }

    #[test]
    fn csv_known_schema_builds_tagged_commands() {
        let text = "url,destination,extra_args,enabled,tag,notes\n\
                    https://example.com/a,downloads/A,,yes,Alpha,first\n\
                    https://example.com/b,,--range 1-2,no,Alpha,skip me\n\
                    https://example.com/c,,--simulate,yes,Beta,\n";
        let imported = read_csv_as_commands_from_text(text).expect("import");
        let jobs = jobs_of(&imported);
        assert_eq!(jobs.len(), 2);
        assert_eq!(jobs[0].tag, "Alpha");
        assert_eq!(jobs[0].notes, "first");
        assert_eq!(jobs[0].dest, "downloads/A");
        assert_eq!(jobs[1].tag, "Beta");
        assert!(jobs[1].raw.contains("--simulate"));
    }

    #[test]
    fn csv_headerless_quoted_command_keeps_spaces_in_destination() {
        // tests/test_audit_regressions.py::test_headerless_csv_preserves_spaces...
        let mut writer = csv::WriterBuilder::new()
            .has_headers(false)
            .flexible(true)
            .from_writer(Vec::new());
        writer
            .write_record(["gallery-dl -d \"D:/Creator  Name\" https://example.com/a"])
            .expect("write");
        let bytes = writer.into_inner().expect("bytes");
        let imported = read_csv_as_commands_from_text(&String::from_utf8(bytes).expect("utf8"))
            .expect("import");
        assert_eq!(jobs_of(&imported)[0].dest, "D:/Creator  Name");
    }

    #[test]
    fn csv_unknown_header_falls_back_to_first_column() {
        let text = "linktext,other\nhttps://example.com/a,x\nhttps://example.com/b,y\n";
        let imported = read_csv_as_commands_from_text(text).expect("import");
        assert_eq!(
            jobs_of(&imported)
                .iter()
                .map(|job| job.url.clone())
                .collect::<Vec<_>>(),
            ["https://example.com/a", "https://example.com/b"]
        );
    }

    #[test]
    fn csv_tsv_content_is_sniffed() {
        let text =
            "url\tenabled\ttag\nhttps://example.com/a\tyes\tT1\nhttps://example.com/b\tno\tT1\n";
        let imported = read_csv_as_commands_from_text(text).expect("import");
        let jobs = jobs_of(&imported);
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].tag, "T1");
    }

    #[test]
    fn csv_duplicate_headers_error() {
        // tests/test_audit_data_boundaries.py (csv half)
        let text = "url, URL \nhttps://example.com/one,https://example.com/two";
        let error = read_csv_as_commands_from_text(text).expect_err("duplicate");
        assert!(error.to_lowercase().contains("duplicate"), "{error}");
    }

    #[test]
    fn csv_battery_matches_python_outputs() {
        // Expected outputs produced by the Python
        // QueueControllerMixin.read_csv_as_commands on the same inputs.
        let cases: &[(&str, &str)] = &[
            (
                "url,destination,enabled,tag\nhttps://example.com/a,downloads/A,yes,Alpha\nhttps://example.com/b,,no,Alpha\n",
                "# Alpha\ngallery-dl -d downloads/A https://example.com/a",
            ),
            (
                "url;enabled;tag\nhttps://example.com/a;yes;T1\nhttps://example.com/b;no;T1\n",
                "# T1\ngallery-dl https://example.com/a",
            ),
            (
                "url|enabled\nhttps://example.com/a|yes\n",
                "gallery-dl https://example.com/a",
            ),
            (
                "https://example.com/a\nhttps://example.com/b\n",
                "https://example.com/a\nhttps://example.com/b",
            ),
            (
                "\"gallery-dl -d \"\"D:/Creator  Name\"\" https://example.com/a\"\n",
                "gallery-dl -d \"D:/Creator  Name\" https://example.com/a",
            ),
            (
                "linktext,other\nhttps://example.com/a,x\nhttps://example.com/b,y\n",
                "https://example.com/a\nhttps://example.com/b",
            ),
            (
                "url, enabled\nhttps://example.com/a, yes\n",
                "gallery-dl https://example.com/a",
            ),
            (
                "url\nhttps://example.com/a\nhttps://example.com/b\n",
                "gallery-dl https://example.com/a\ngallery-dl https://example.com/b",
            ),
            ("1,2\n3,4\n", "1\n3"),
            (
                "url,notes\n\"https://example.com/a,x\",hello\n",
                "#@notes hello\ngallery-dl https://example.com/a,x",
            ),
            (
                "url,enabled\r\nhttps://example.com/a,yes\r\n",
                "gallery-dl https://example.com/a",
            ),
            (
                "#tag\nhttps://example.com/a\n",
                "#tag\nhttps://example.com/a",
            ),
            (
                "https://example.com/a;extra\nhttps://example.com/b;extra\n",
                "https://example.com/a\nhttps://example.com/b",
            ),
            (
                "url,extra_args\nhttps://example.com/a,\"--range 1-2\"\n",
                "gallery-dl https://example.com/a --range 1-2",
            ),
            (
                "foo,foo\nhttps://example.com/a,x\n",
                "https://example.com/a",
            ),
            (
                "URL,Destination,Extra Args,Enabled,Tag,Notes,Command\nhttps://example.com/one,downloads/One,,yes,One,,\nhttps://example.com/two,downloads/Two,'--no-check-certificate,yes,Two,,\n,,,no,Three,Disabled example,\n,,,yes,Full command example,,\"gallery-dl -d \"\"downloads/ArtistFour\"\" https://example.com/user/artist-four\"\n",
                "# One\ngallery-dl -d downloads/One https://example.com/one\n# Two\ngallery-dl -d downloads/Two https://example.com/two --no-check-certificate\n# Full command example\ngallery-dl -d \"downloads/ArtistFour\" https://example.com/user/artist-four",
            ),
            (
                "url,enabled\n\nhttps://example.com/a,yes\n\nhttps://example.com/b,yes\n",
                "gallery-dl https://example.com/a\ngallery-dl https://example.com/b",
            ),
            (
                "url,enabled,tag\nhttps://example.com/a\n",
                "gallery-dl https://example.com/a",
            ),
            (
                "url,enabled\nhttps://example.com/a,yes,EXTRA,more\n",
                "gallery-dl https://example.com/a",
            ),
            (
                "url,enabled\n,yes\nhttps://example.com/b,yes\n",
                "gallery-dl https://example.com/b",
            ),
            ("url,enabled\n", ""),
            (
                "url,enabled\nhttps://example.com/a,yes",
                "gallery-dl https://example.com/a",
            ),
            ("linktext\nhttps://example.com/a\n", "https://example.com/a"),
            ("# comment\n", "# comment"),
        ];
        for (index, (text, expected)) in cases.iter().enumerate() {
            let imported = read_csv_as_commands_from_text(text).expect("import battery case");
            assert_eq!(imported, *expected, "case {index}: {text:?}");
        }
    }

    #[test]
    fn csv_template_round_trip_unescapes_formula_trigger() {
        let text = "URL,Destination,Extra Args,Enabled,Tag,Notes,Command\n\
                    https://example.com/one,downloads/One,,yes,One,,\n\
                    https://example.com/two,downloads/Two,'--no-check-certificate,yes,Two,,\n";
        let imported = read_csv_as_commands_from_text(text).expect("import");
        assert!(imported.contains("--no-check-certificate"));
        assert!(!imported.contains("'--no-check-certificate"));
    }

    #[test]
    fn csv_multiline_quoted_cell_becomes_one_command() {
        let text = "url,extra_args\n\"https://example.com/a\n--simulate\",--range 1-2\n";
        let imported = read_csv_as_commands_from_text(text).expect("import");
        let jobs = jobs_of(&imported);
        assert_eq!(jobs.len(), 1);
        assert!(jobs[0].raw.contains("--simulate"));
    }

    #[test]
    fn csv_empty_and_comment_only_inputs() {
        assert_eq!(read_csv_as_commands_from_text("").expect("empty"), "");
        assert_eq!(read_csv_as_commands_from_text("  \n").expect("blank"), "");
        let imported =
            read_csv_as_commands_from_text("#tag\nhttps://example.com/a\n").expect("comment");
        assert!(imported.contains("#tag"));
    }

    #[test]
    fn csv_raw_line_fallback_when_first_column_empty() {
        let imported = read_csv_as_commands_from_text(",\n,\n").expect("fallback");
        assert_eq!(imported, ",\n,");
    }

    #[test]
    fn xlsx_archive_validation_rejects_non_zip() {
        let dir = temp_dir("badzip");
        let path = dir.join("bad.xlsx");
        std::fs::write(&path, "not a zip").expect("write");
        let error = validate_xlsx_archive(&path).expect_err("invalid");
        assert!(error.starts_with("Invalid XLSX/ZIP file:"), "{error}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn xlsx_archive_validation_rejects_too_many_members() {
        let dir = temp_dir("manyzip");
        let path = dir.join("many.xlsx");
        let file = File::create(&path).expect("create");
        let mut archive = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for index in 0..=MAX_XLSX_ARCHIVE_MEMBERS {
            archive
                .start_file(format!("member{index}.txt"), options)
                .expect("start member");
            archive.write_all(b"x").expect("write member");
        }
        archive.finish().expect("finish");
        let error = validate_xlsx_archive(&path).expect_err("too many");
        assert!(error.contains("too many archive members"), "{error}");
        let _ = std::fs::remove_dir_all(dir);
    }

    fn write_xlsx(path: &Path, rows: &[Vec<String>]) {
        let mut workbook = rust_xlsxwriter::Workbook::new();
        let worksheet = workbook.add_worksheet();
        for (row_index, row) in rows.iter().enumerate() {
            for (col_index, value) in row.iter().enumerate() {
                worksheet
                    .write_string(
                        u32::try_from(row_index).expect("row"),
                        u16::try_from(col_index).expect("col"),
                        value.clone(),
                    )
                    .expect("write cell");
            }
        }
        workbook.save(path).expect("save xlsx");
    }

    #[test]
    fn csv_and_xlsx_preserve_literal_apostrophes_in_tags_and_notes() {
        let dir = temp_dir("literal-formula-prefix");
        let path = dir.join("literal.xlsx");
        let rows = vec![
            vec!["URL".into(), "Tag".into(), "Notes".into()],
            vec![
                "https://example.com/a".into(),
                "'=tag".into(),
                "''-notes".into(),
            ],
        ];
        write_xlsx(&path, &rows);
        let csv = rows
            .iter()
            .map(|row| {
                row.iter()
                    .map(|cell| gdl_core::sanitize_spreadsheet_cell(cell))
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .collect::<Vec<_>>()
            .join("\n");
        let xlsx_queue = read_xlsx_as_commands(&path).expect("literal XLSX");
        let csv_queue = read_csv_as_commands_from_text(&csv).expect("escaped CSV");
        assert_eq!(xlsx_queue, csv_queue);
        let jobs = parse_text_database(&xlsx_queue).expect("generated queue");
        assert_eq!(jobs[0].tag, "'=tag");
        assert_eq!(jobs[0].notes, "''-notes");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn converted_spreadsheet_budget_includes_separators_and_multibyte_text() {
        let mut output = String::new();
        push_import_line(&mut output, "abc", 6).expect("first row");
        push_import_line(&mut output, "é", 6).expect("fits exactly");
        assert_eq!(output, "abc\né");
        assert!(push_import_line(&mut output, "z", 6).is_err());
        assert_eq!(output, "abc\né");
    }

    #[test]
    fn xlsx_known_schema_and_headerless_rows() {
        let dir = temp_dir("xlsx");
        // Known schema (tests/test_spreadsheet_exports.py shape).
        let path = dir.join("known.xlsx");
        write_xlsx(
            &path,
            &[
                vec![
                    "URL".into(),
                    "Destination".into(),
                    "Extra Args".into(),
                    "Enabled".into(),
                    "Tag".into(),
                    "Notes".into(),
                    "Command".into(),
                ],
                vec![
                    "https://example.com/one".into(),
                    "downloads/One".into(),
                    "".into(),
                    "yes".into(),
                    "One".into(),
                    "".into(),
                    "".into(),
                ],
                vec![
                    "https://example.com/two".into(),
                    "downloads/Two".into(),
                    "--no-check-certificate".into(),
                    "yes".into(),
                    "Two".into(),
                    "".into(),
                    "".into(),
                ],
            ],
        );
        let jobs = jobs_of(&read_xlsx_as_commands(&path).expect("read"));
        assert_eq!(jobs.len(), 2);
        assert!(jobs[1].raw.contains("--no-check-certificate"));

        // Headerless commands keep spaces in every row
        // (test_headerless_xlsx_preserves_spaces_in_every_command_row).
        let path = dir.join("headerless.xlsx");
        write_xlsx(
            &path,
            &[
                vec!["gallery-dl -d \"D:/Creator  Name\" https://example.com/0".into()],
                vec!["gallery-dl -d \"D:/Creator  Name\" https://example.com/1".into()],
            ],
        );
        let jobs = jobs_of(&read_xlsx_as_commands(&path).expect("read"));
        assert_eq!(
            jobs.iter().map(|job| job.dest.clone()).collect::<Vec<_>>(),
            ["D:/Creator  Name", "D:/Creator  Name"]
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn xlsx_reads_the_active_worksheet() {
        let dir = temp_dir("xlsxactive");
        let path = dir.join("active.xlsx");
        let mut workbook = rust_xlsxwriter::Workbook::new();
        workbook
            .add_worksheet()
            .set_name("README")
            .expect("name")
            .write_string(0, 0, "not a command")
            .expect("cell");
        workbook
            .add_worksheet()
            .set_name("Data")
            .expect("name")
            .write_string(0, 0, "https://example.com/active")
            .expect("cell");
        workbook
            .worksheet_from_name("Data")
            .expect("active sheet")
            .set_active(true);
        workbook.save(&path).expect("save");
        let jobs = jobs_of(&read_xlsx_as_commands(&path).expect("read active sheet"));
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].url, "https://example.com/active");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn xlsx_rejects_an_active_chart_sheet() {
        use rust_xlsxwriter::{Chart, ChartType, Workbook};

        let dir = temp_dir("xlsx-chart");
        let path = dir.join("chart.xlsx");
        let mut workbook = Workbook::new();
        workbook
            .add_worksheet()
            .write_number(0, 0, 10)
            .expect("chart source");
        let mut chart = Chart::new(ChartType::Column);
        chart.add_series().set_values("Sheet1!$A$1");
        let sheet = workbook.add_chartsheet();
        sheet.set_active(true);
        sheet.insert_chart(0, 0, &chart).expect("insert chart");
        workbook.save(&path).expect("save");

        let error = read_xlsx_as_commands(&path).expect_err("active chart sheet");
        assert!(error.contains("active XLSX sheet"), "{error}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn xlsx_template_rows_round_trip_like_python() {
        // tests/test_spreadsheet_exports.py template pack import shape.
        let dir = temp_dir("xlsx-template");
        let path = dir.join("template.xlsx");
        write_xlsx(
            &path,
            &[
                vec![
                    "URL".into(),
                    "Destination".into(),
                    "Extra Args".into(),
                    "Enabled".into(),
                    "Tag".into(),
                    "Notes".into(),
                    "Command".into(),
                ],
                vec![
                    "https://example.com/user/artist-one".into(),
                    "downloads/ArtistOne".into(),
                    "".into(),
                    "yes".into(),
                    "ArtistOne".into(),
                    "".into(),
                    "".into(),
                ],
                vec![
                    "https://example.com/user/artist-two".into(),
                    "downloads/Two".into(),
                    "--no-check-certificate".into(),
                    "yes".into(),
                    "ArtistTwo".into(),
                    "".into(),
                    "".into(),
                ],
                vec![
                    "https://example.com/user/disabled-row".into(),
                    "".into(),
                    "".into(),
                    "no".into(),
                    "ArtistThree".into(),
                    "Disabled example".into(),
                    "".into(),
                ],
                vec![
                    "".into(),
                    "".into(),
                    "".into(),
                    "yes".into(),
                    "Full command example".into(),
                    "".into(),
                    "gallery-dl -d \"downloads/ArtistFour\" https://example.com/user/artist-four"
                        .into(),
                ],
            ],
        );
        let jobs = jobs_of(&read_xlsx_as_commands(&path).expect("read"));
        assert_eq!(jobs.len(), 3);
        assert!(jobs[1].raw.contains("--no-check-certificate"));
        assert_eq!(jobs[2].tag, "Full command example");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn xlsx_numeric_cells_match_python_str() {
        let dir = temp_dir("xlsx-numeric");
        let path = dir.join("numeric.xlsx");
        let mut workbook = rust_xlsxwriter::Workbook::new();
        let worksheet = workbook.add_worksheet();
        worksheet.write_string(0, 0, "url").expect("h1");
        worksheet.write_string(0, 1, "enabled").expect("h2");
        worksheet
            .write_string(1, 0, "https://example.com/kept")
            .expect("url1");
        worksheet.write_number(1, 1, 1).expect("one cell");
        worksheet
            .write_string(2, 0, "https://example.com/skipped")
            .expect("url2");
        worksheet.write_number(2, 1, 0).expect("zero cell");
        workbook.save(&path).expect("save");
        let jobs = jobs_of(&read_xlsx_as_commands(&path).expect("read"));
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].url, "https://example.com/kept");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn xlsx_leading_empty_rows_match_openpyxl_iteration() {
        let dir = temp_dir("xlsx-offset");
        let path = dir.join("offset.xlsx");
        let mut workbook = rust_xlsxwriter::Workbook::new();
        let worksheet = workbook.add_worksheet();
        worksheet
            .write_string(2, 0, "https://example.com/deep")
            .expect("write deep cell");
        workbook.save(&path).expect("save");
        let imported = read_xlsx_as_commands(&path).expect("read");
        assert_eq!(imported, "https://example.com/deep");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn xlsx_boolean_false_enabled_cell_skips_row() {
        let dir = temp_dir("xlsx-bool");
        let path = dir.join("bool.xlsx");
        let mut workbook = rust_xlsxwriter::Workbook::new();
        let worksheet = workbook.add_worksheet();
        worksheet.write_string(0, 0, "url").expect("h1");
        worksheet.write_string(0, 1, "enabled").expect("h2");
        worksheet
            .write_string(1, 0, "https://example.com/kept")
            .expect("url");
        worksheet.write_boolean(1, 1, true).expect("true cell");
        worksheet
            .write_string(2, 0, "https://example.com/skipped")
            .expect("url2");
        worksheet.write_boolean(2, 1, false).expect("false cell");
        workbook.save(&path).expect("save");
        let jobs = jobs_of(&read_xlsx_as_commands(&path).expect("read"));
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].url, "https://example.com/kept");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn xlsx_duplicate_headers_error() {
        let dir = temp_dir("xlsx-dup");
        let path = dir.join("dup.xlsx");
        write_xlsx(
            &path,
            &[
                vec!["url".into(), " URL ".into()],
                vec![
                    "https://example.com/one".into(),
                    "https://example.com/two".into(),
                ],
            ],
        );
        let error = read_xlsx_as_commands(&path).expect_err("duplicate");
        assert!(error.to_lowercase().contains("duplicate"), "{error}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn xlsx_too_many_columns_error() {
        let dir = temp_dir("xlsx-cols");
        let path = dir.join("cols.xlsx");
        let header: Vec<String> = (0..=MAX_XLSX_COLUMNS)
            .map(|index| format!("col{index}"))
            .collect();
        write_xlsx(&path, &[header, vec!["x".into()]]);
        let error = read_xlsx_as_commands(&path).expect_err("too wide");
        assert!(error.contains("dimensions exceed"), "{error}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn xlsx_rejects_sparse_sheet_that_exceeds_the_dense_cell_limit() {
        let dir = temp_dir("xlsx-sparse");
        let path = dir.join("sparse.xlsx");
        let mut workbook = rust_xlsxwriter::Workbook::new();
        let sheet = workbook.add_worksheet();
        sheet.write_string(0, 0, "URL").expect("header");
        sheet
            .write_string(
                (MAX_XLSX_CELLS / MAX_XLSX_COLUMNS) as u32,
                (MAX_XLSX_COLUMNS - 1) as u16,
                "https://example.com/a",
            )
            .expect("far cell");
        workbook.save(&path).expect("save workbook");
        let error = read_xlsx_as_commands(&path).expect_err("dense cell limit");
        assert!(error.contains("dimensions exceed"), "{error}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn import_dispatch_by_suffix() {
        let dir = temp_dir("dispatch");
        let txt = dir.join("links.txt");
        std::fs::write(&txt, "https://example.com/a\n").expect("write txt");
        assert_eq!(
            read_import_as_commands(&txt).expect("txt"),
            "https://example.com/a\n"
        );
        let upper = dir.join("links.CSV");
        std::fs::write(&upper, "url,enabled\nhttps://example.com/a,yes\n").expect("write csv");
        assert!(
            read_import_as_commands(&upper)
                .expect("csv")
                .contains("https://example.com/a")
        );
        let tsv_named = dir.join("links.tsv");
        std::fs::write(
            &tsv_named,
            "url\tenabled\ttag\tnotes\nhttps://example.com/a\tyes\tart\tA, B\nhttps://example.com/b\tno\tart\t",
        )
        .expect("write tsv");
        assert_eq!(
            read_import_as_commands(&tsv_named).expect("TSV as commands"),
            "# art\n#@notes A, B\ngallery-dl https://example.com/a"
        );
        assert!(validate_import_text("https://example.com/a").is_ok());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn python_value_rendering_matches_str_semantics() {
        assert_eq!(python_str_value(&Data::Bool(false)), "False");
        assert_eq!(python_str_value(&Data::Bool(true)), "True");
        assert_eq!(python_str_value(&Data::Int(7)), "7");
        assert_eq!(python_str_value(&Data::Float(2.0)), "2");
        assert_eq!(python_str_value(&Data::Float(0.0)), "0");
        assert_eq!(python_float_repr(2.0), "2.0");
        assert_eq!(python_float_repr(1.5), "1.5");
        assert_eq!(python_float_repr(1e20), "1e+20");
        assert_eq!(python_float_repr(1e-5), "1e-05");
        assert_eq!(python_float_repr(f64::NAN), "nan");
        assert_eq!(python_or_empty_str(&Data::Bool(false)), "");
        assert_eq!(python_or_empty_str(&Data::Int(0)), "");
        assert_eq!(python_or_empty_str(&Data::Float(0.0)), "");
        assert_eq!(python_or_empty_str(&Data::String("0".into())), "0");
        assert_eq!(python_or_empty_str(&Data::Bool(true)), "True");
    }
}
