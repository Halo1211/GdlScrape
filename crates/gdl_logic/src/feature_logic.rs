//! Pure helpers for schedules, option discovery, and visual filters.
//!
//! Ported from `gallery_dl_app/feature_logic.py`. The Python helpers rely on
//! `ast.literal_eval`/`repr` and naive local datetimes; those semantics are
//! reproduced here without invoking Python.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Datelike, Days, Local, NaiveDateTime, TimeDelta, TimeZone};
use serde_json::{Number, Value};

/// Fallback catalog used when gallery-dl help output cannot be parsed.
pub const FALLBACK_OPTIONS: &[(&str, &str, bool)] = &[
    ("--range", "File index range", true),
    ("--chapter-range", "Chapter range", true),
    ("--filter", "Metadata filter expression", true),
    ("--chapter-filter", "Chapter filter expression", true),
    ("--download-archive", "SQLite archive path", true),
    ("--cookies-from-browser", "Browser cookie source", true),
    ("--cookies", "Netscape cookies.txt file", true),
    ("--proxy", "HTTP/SOCKS proxy", true),
    ("--user-agent", "HTTP User-Agent", true),
    ("--retries", "Retry count", true),
    ("--http-timeout", "Connection timeout", true),
    ("--sleep", "Delay between downloads", true),
    ("--sleep-request", "Delay between requests", true),
    ("--filesize-min", "Minimum file size", true),
    ("--filesize-max", "Maximum file size", true),
    ("--write-metadata", "Write metadata JSON", false),
    ("--write-info-json", "Write gallery info JSON", false),
    ("--zip", "Create ZIP archive", false),
    ("--cbz", "Create CBZ archive", false),
    ("--simulate", "Do not download", false),
    ("--no-skip", "Do not skip existing files", false),
];

/// One catalog entry: `(flag, description, requires_value)`.
pub type HelpOption = (String, String, bool);

fn option_requires_value(signature_tail: &str) -> bool {
    // Distinguish required metavariables from fully optional ones.
    let remainder = signature_tail.trim();
    if remainder.is_empty() {
        return false;
    }
    let fully_optional = remainder.len() >= 3
        && remainder.starts_with('[')
        && remainder.ends_with(']')
        && !remainder[1..remainder.len() - 1].contains(']');
    !fully_optional
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Find the first `--[\w-]+` match, returning the flag and its end offset.
fn find_flag(haystack: &str) -> Option<(String, usize)> {
    let mut search_from = 0;
    while let Some(relative) = haystack[search_from..].find("--") {
        let start = search_from + relative;
        let after = start + 2;
        let mut end = after;
        for (offset, c) in haystack[after..].char_indices() {
            if is_word_char(c) || c == '-' {
                end = after + offset + c.len_utf8();
            } else {
                break;
            }
        }
        if end > after {
            return Some((haystack[start..end].to_owned(), end));
        }
        search_from = start + 1;
    }
    None
}

/// Split lines the way Python's `str.splitlines()` does.
fn python_lines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((index, c)) = chars.next() {
        let boundary_len = match c {
            '\r' => {
                if matches!(chars.peek(), Some((_, '\n'))) {
                    chars.next();
                    2
                } else {
                    1
                }
            }
            '\n' | '\u{000b}' | '\u{000c}' | '\u{001c}' | '\u{001d}' | '\u{001e}' | '\u{0085}'
            | '\u{2028}' | '\u{2029}' => 1,
            _ => continue,
        };
        lines.push(&text[start..index]);
        start = index + boundary_len;
    }
    if start < text.len() {
        lines.push(&text[start..]);
    }
    lines
}

/// Match `^\s{2,}(.+?)\s{2,}(\S.*)$`, returning `(flag_blob, description)`.
fn split_flag_and_description(line: &str) -> Option<(&str, &str)> {
    let mut leading_whitespace = 0usize;
    let mut content_start = line.len();
    for (index, c) in line.char_indices() {
        if c.is_whitespace() {
            leading_whitespace += 1;
        } else {
            content_start = index;
            break;
        }
    }
    if leading_whitespace < 2 || content_start == line.len() {
        return None;
    }
    // The second `\s{2,}` wants the first whitespace run of two or more
    // characters that is followed by a non-whitespace character.
    let mut run_start = content_start;
    let mut run_length = 0usize;
    for (relative, c) in line[content_start..].char_indices() {
        let position = content_start + relative;
        if c.is_whitespace() {
            if run_length == 0 {
                run_start = position;
            }
            run_length += 1;
        } else {
            if run_length >= 2 {
                return Some((&line[content_start..run_start], &line[position..]));
            }
            run_length = 0;
        }
    }
    // The leading `\s{2,}` can also backtrack so that the lazy group takes a
    // single whitespace character and the trailing `\s{2,}` the last two:
    // possible whenever the indent is at least five characters. This is how
    // wrapped description lines (indent 30, no double space) match the regex.
    if leading_whitespace >= 5 {
        let flag_start = line
            .char_indices()
            .take(leading_whitespace)
            .nth(leading_whitespace - 3)
            .map(|(index, _)| index)?;
        let flag_char = line[flag_start..].chars().next()?;
        return Some((
            &line[flag_start..flag_start + flag_char.len_utf8()],
            &line[content_start..],
        ));
    }
    None
}

fn append_continuation(
    options: &mut BTreeMap<String, HelpOption>,
    current: &Option<String>,
    line: &str,
) {
    let Some(flag) = current else {
        return;
    };
    if let Some(entry) = options.get_mut(flag) {
        let merged = format!("{} {}", entry.1, line.trim());
        entry.1 = merged.trim().to_owned();
    }
}

/// Parse the installed gallery-dl help output into a searchable catalog.
pub fn parse_help_options(text: &str) -> Vec<HelpOption> {
    let mut options: BTreeMap<String, HelpOption> = BTreeMap::new();
    let mut current: Option<String> = None;
    for raw_line in python_lines(text) {
        let line = raw_line.trim_end();
        if let Some((flag_blob, description)) = split_flag_and_description(line) {
            let Some((flag, flag_end)) = find_flag(flag_blob) else {
                if current.is_some() && line.starts_with("        ") {
                    append_continuation(&mut options, &current, line);
                } else {
                    current = None;
                }
                continue;
            };
            let remainder = flag_blob[flag_end..].trim();
            options.insert(
                flag.clone(),
                (
                    flag.clone(),
                    description.trim().to_owned(),
                    option_requires_value(remainder),
                ),
            );
            current = Some(flag);
        } else if line.starts_with("  ") && line.contains("--") {
            // Long signatures such as --cookies-from-browser have no room for
            // a same-line description; argparse wraps the description onto the
            // following indented line. Keep the declaration so continuation
            // lines can populate its description instead of dropping the flag.
            let Some((flag, flag_end)) = find_flag(line) else {
                current = None;
                continue;
            };
            let remainder = line[flag_end..].trim();
            options.insert(
                flag.clone(),
                (
                    flag.clone(),
                    String::new(),
                    option_requires_value(remainder),
                ),
            );
            current = Some(flag);
        } else if current.is_some() && line.starts_with("        ") && !line.trim().is_empty() {
            append_continuation(&mut options, &current, line);
        } else {
            current = None;
        }
    }
    if options.is_empty() {
        FALLBACK_OPTIONS
            .iter()
            .map(|(flag, description, requires_value)| {
                (
                    (*flag).to_owned(),
                    (*description).to_owned(),
                    *requires_value,
                )
            })
            .collect()
    } else {
        // BTreeMap iteration is sorted by flag, matching
        // `sorted(options.values())` for the unique flags used as keys.
        options.into_values().collect()
    }
}

/// Build a gallery-dl/Python-style expression from validated UI rules.
pub fn build_filter_expression<'a>(
    rules: impl IntoIterator<Item = (&'a str, &'a str, &'a str)>,
    joiner: &str,
) -> Result<String, String> {
    let conjunction = if joiner.to_lowercase() == "or" {
        "or"
    } else {
        "and"
    };
    const ALLOWED_OPERATORS: [&str; 9] =
        ["==", "!=", ">", ">=", "<", "<=", "in", "not in", "contains"];
    let mut expressions: Vec<String> = Vec::new();
    for (raw_field, raw_operator, raw_value) in rules {
        let field = raw_field.trim();
        let operator = raw_operator.trim().to_lowercase();
        let raw_value = raw_value.trim();
        if field.is_empty() && raw_value.is_empty() {
            continue;
        }
        if !is_valid_filter_field(field) {
            return Err(format!("Invalid metadata field: {field}"));
        }
        if !ALLOWED_OPERATORS.contains(&operator.as_str()) {
            return Err(format!("Unsupported operator: {operator}"));
        }
        if raw_value.is_empty() {
            return Err(format!("A value is required for {field}"));
        }
        let value = filter_value(raw_value)?;
        if operator == "contains" {
            expressions.push(format!("{value} in {field}"));
        } else {
            expressions.push(format!("{field} {operator} {value}"));
        }
    }
    Ok(expressions.join(&format!(" {conjunction} ")))
}

fn is_valid_filter_field(field: &str) -> bool {
    // Accept metadata lookups without allowing them to become expressions.
    //
    // The visual builder supports normal keys, dotted attributes, and indexed
    // lookups such as ``items[-1]``. A character-only regular expression is not
    // enough here: it also accepted ``width-height`` as subtraction and
    // malformed values such as ``metadata[`` that gallery-dl later rejected.
    // Validate the parsed expression shape and reject Python's introspection
    // attributes (the equivalent of the AST walk in the Python version).
    if field.is_empty()
        || !field
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '[' | ']' | '-'))
    {
        return false;
    }
    let bytes = field.as_bytes();
    let mut pos = 0usize;
    let Some(first) = parse_field_name(bytes, &mut pos) else {
        return false;
    };
    if first.starts_with("__") {
        return false;
    }
    while pos < bytes.len() {
        match bytes[pos] {
            b'.' => {
                pos += 1;
                let Some(attribute) = parse_field_name(bytes, &mut pos) else {
                    return false;
                };
                if attribute.starts_with("__") {
                    return false;
                }
            }
            b'[' => {
                pos += 1;
                if !parse_field_index(field, &mut pos) {
                    return false;
                }
                if bytes.get(pos) != Some(&b']') {
                    return false;
                }
                pos += 1;
            }
            _ => return false,
        }
    }
    true
}

fn parse_field_name<'a>(bytes: &'a [u8], pos: &mut usize) -> Option<&'a str> {
    let start = *pos;
    match bytes.get(*pos) {
        Some(&first) if first.is_ascii_alphabetic() || first == b'_' => *pos += 1,
        _ => return None,
    }
    while let Some(&next) = bytes.get(*pos) {
        if next.is_ascii_alphanumeric() || next == b'_' {
            *pos += 1;
        } else {
            break;
        }
    }
    // The caller has already restricted the field to ASCII characters.
    let name = std::str::from_utf8(&bytes[start..*pos]).ok()?;
    if is_python_keyword(name) {
        return None;
    }
    Some(name)
}

/// Python hard keywords (including the `True`/`False`/`None` constants, which
/// the AST walk rejects as subscripts) can never be field names.
fn is_python_keyword(name: &str) -> bool {
    matches!(
        name,
        "False"
            | "None"
            | "True"
            | "and"
            | "as"
            | "assert"
            | "async"
            | "await"
            | "break"
            | "class"
            | "continue"
            | "def"
            | "del"
            | "elif"
            | "else"
            | "except"
            | "finally"
            | "for"
            | "from"
            | "global"
            | "if"
            | "import"
            | "in"
            | "is"
            | "lambda"
            | "nonlocal"
            | "not"
            | "or"
            | "pass"
            | "raise"
            | "return"
            | "try"
            | "while"
            | "with"
            | "yield"
    )
}

fn parse_field_index(field: &str, pos: &mut usize) -> bool {
    let bytes = field.as_bytes();
    match bytes.get(*pos) {
        Some(b'-') => {
            *pos += 1;
            parse_field_int_token(field, pos)
        }
        Some(&first) if first.is_ascii_digit() => parse_field_int_token(field, pos),
        Some(&first) if first.is_ascii_alphabetic() || first == b'_' => {
            match parse_field_name(bytes, pos) {
                Some(name) => !name.starts_with("__"),
                None => false,
            }
        }
        _ => false,
    }
}

fn parse_field_int_token(field: &str, pos: &mut usize) -> bool {
    let bytes = field.as_bytes();
    let start = *pos;
    while let Some(&next) = bytes.get(*pos) {
        if next.is_ascii_alphanumeric() || next == b'_' {
            *pos += 1;
        } else {
            break;
        }
    }
    if start == *pos {
        return false;
    }
    valid_python_int_literal(&field[start..*pos])
}

/// Whether `token` is a valid Python integer literal (decimal, hex, octal or
/// binary), including its underscore and leading-zero rules.
fn valid_python_int_literal(token: &str) -> bool {
    let (digits, radix) = if let Some(rest) = token.strip_prefix("0x").or(token.strip_prefix("0X"))
    {
        (rest, 16)
    } else if let Some(rest) = token.strip_prefix("0o").or(token.strip_prefix("0O")) {
        (rest, 8)
    } else if let Some(rest) = token.strip_prefix("0b").or(token.strip_prefix("0B")) {
        (rest, 2)
    } else {
        (token, 10)
    };
    // A single underscore may follow a base prefix (``0x_ff``).
    let digits = if radix != 10 {
        digits.strip_prefix('_').unwrap_or(digits)
    } else {
        digits
    };
    if !valid_digit_run_radix(digits, radix) {
        return false;
    }
    if radix == 10 {
        let cleaned: String = digits.chars().filter(|&c| c != '_').collect();
        if cleaned.len() > 1 && cleaned.starts_with('0') && cleaned.chars().any(|c| c != '0') {
            return false;
        }
    }
    true
}

/// A Python digit run: digits separated by single underscores, with no
/// leading or trailing underscore.
fn valid_digit_run(run: &str) -> bool {
    valid_digit_run_radix(run, 10)
}

fn valid_digit_run_radix(run: &str, radix: u32) -> bool {
    !run.is_empty()
        && !run.starts_with('_')
        && !run.ends_with('_')
        && !run.contains("__")
        && run
            .chars()
            .all(|c| c == '_' || c.to_digit(radix).is_some_and(|digit| digit < radix))
}

fn filter_value(raw: &str) -> Result<String, String> {
    match raw.to_lowercase().as_str() {
        "true" => return Ok("True".to_owned()),
        "false" => return Ok("False".to_owned()),
        "none" => return Ok("None".to_owned()),
        _ => {}
    }
    if let Some(value) = parse_python_literal(raw).or_else(|| {
        (!raw.trim_start().starts_with('(') && raw.contains(','))
            .then(|| parse_python_literal(&format!("({raw})")))
            .flatten()
    }) {
        ensure_finite_numbers(&value)?;
        // Cross-check with the shared core validator whenever the literal has
        // an exact JSON representation (big integers and complex numbers are
        // already covered by `ensure_finite_numbers`).
        if let Some(json_value) = py_value_to_json(&value) {
            gdl_core::validate_finite_numbers(&json_value)?;
        }
        return Ok(py_repr(&value));
    }
    if is_decimal_fallback_int(raw) {
        return Ok(normalize_decimal_int(raw));
    }
    Ok(python_repr_str(raw))
}

/// Mirrors the fallback regex `-?[0-9]+` in the Python version.
fn is_decimal_fallback_int(raw: &str) -> bool {
    let digits = raw.strip_prefix('-').unwrap_or(raw);
    !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit())
}

/// Normalize a decimal integer the way Python's `repr(int(raw, 10))` does.
fn normalize_decimal_int(raw: &str) -> String {
    let (negative, digits) = match raw.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, raw),
    };
    let trimmed = digits.trim_start_matches('0');
    let normalized = if trimmed.is_empty() { "0" } else { trimmed };
    if negative && normalized != "0" {
        format!("-{normalized}")
    } else {
        normalized.to_owned()
    }
}

fn finite_error() -> String {
    if let Ok(number) = "1e9999".parse::<Number>() {
        let value = Value::Number(number);
        if let Err(message) = gdl_core::validate_finite_numbers(&value) {
            return message;
        }
    }
    "Numeric values must be finite".to_owned()
}

fn ensure_finite_numbers(value: &PyValue) -> Result<(), String> {
    match value {
        PyValue::Float(number) => {
            if number.is_finite() {
                Ok(())
            } else {
                Err(finite_error())
            }
        }
        PyValue::Complex(real, imaginary) => {
            if real.is_finite() && imaginary.is_finite() {
                Ok(())
            } else {
                Err(finite_error())
            }
        }
        PyValue::Tuple(items) | PyValue::List(items) | PyValue::Set(items) => {
            for item in items {
                ensure_finite_numbers(item)?;
            }
            Ok(())
        }
        PyValue::Dict(entries) => {
            for (key, item) in entries {
                ensure_finite_numbers(key)?;
                ensure_finite_numbers(item)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn py_value_to_json(value: &PyValue) -> Option<Value> {
    match value {
        PyValue::Null => Some(Value::Null),
        PyValue::Bool(flag) => Some(Value::Bool(*flag)),
        PyValue::Int(text) => {
            if let Ok(number) = text.parse::<i64>() {
                Some(Value::Number(number.into()))
            } else if let Ok(number) = text.parse::<u64>() {
                Some(Value::Number(number.into()))
            } else {
                None
            }
        }
        PyValue::Float(number) => Number::from_f64(*number).map(Value::Number),
        PyValue::Str(text) => Some(Value::String(text.clone())),
        PyValue::Bytes(_) | PyValue::Ellipsis => Some(Value::String(String::new())),
        PyValue::Complex(_, _) => None,
        PyValue::Tuple(items) | PyValue::List(items) | PyValue::Set(items) => items
            .iter()
            .map(py_value_to_json)
            .collect::<Option<Vec<_>>>()
            .map(Value::Array),
        PyValue::Dict(entries) => entries
            .iter()
            .map(|(key, item)| {
                Some(Value::Array(vec![
                    py_value_to_json(key)?,
                    py_value_to_json(item)?,
                ]))
            })
            .collect::<Option<Vec<_>>>()
            .map(Value::Array),
    }
}

/// A Python literal value, as produced by `ast.literal_eval`.
#[derive(Clone, Debug, PartialEq)]
enum PyValue {
    Null,
    Bool(bool),
    Int(String),
    Float(f64),
    Complex(f64, f64),
    Str(String),
    Bytes(Vec<u8>),
    Tuple(Vec<PyValue>),
    List(Vec<PyValue>),
    Set(Vec<PyValue>),
    Dict(Vec<(PyValue, PyValue)>),
    Ellipsis,
}

fn parse_python_literal(raw: &str) -> Option<PyValue> {
    let mut parser = LiteralParser {
        chars: raw.chars().collect(),
        pos: 0,
        depth: 0,
    };
    let value = parser.parse_value()?;
    parser.skip_whitespace();
    if parser.pos == parser.chars.len() {
        Some(value)
    } else {
        None
    }
}

struct LiteralParser {
    chars: Vec<char>,
    pos: usize,
    depth: usize,
}

impl LiteralParser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<char> {
        self.chars.get(self.pos + offset).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let current = self.peek()?;
        self.pos += 1;
        Some(current)
    }

    fn eat(&mut self, expected: char) -> bool {
        if self.peek() == Some(expected) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn skip_whitespace(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.pos += 1;
        }
    }

    fn starts_with(&self, text: &str) -> bool {
        text.chars()
            .enumerate()
            .all(|(offset, c)| self.peek_at(offset) == Some(c))
    }

    fn parse_value(&mut self) -> Option<PyValue> {
        // CPython's literal parser has a nesting limit; without one a value
        // like "[[[[..." overflows the stack instead of being rejected.
        const MAX_LITERAL_DEPTH: usize = 100;
        if self.depth >= MAX_LITERAL_DEPTH {
            return None;
        }
        self.depth += 1;
        let value = self.parse_value_inner();
        self.depth -= 1;
        value
    }

    fn parse_value_inner(&mut self) -> Option<PyValue> {
        self.skip_whitespace();
        let current = self.peek()?;
        let mut value = match current {
            '[' => self.parse_list()?,
            '(' => self.parse_parenthesized()?,
            '{' => self.parse_brace()?,
            '\'' | '"' => self.parse_string_literal()?,
            '.' => {
                if self.starts_with("...") {
                    self.pos += 3;
                    PyValue::Ellipsis
                } else if self.peek_at(1).is_some_and(|c| c.is_ascii_digit()) {
                    self.parse_number()?
                } else {
                    return None;
                }
            }
            '+' | '-' => self.parse_signed_numeric()?,
            c if c.is_ascii_digit() => self.parse_number()?,
            c if c.is_alphabetic() || c == '_' => {
                if let Some(parsed) = self.try_parse_string_token_prefix() {
                    parsed
                } else {
                    match self.parse_identifier()?.as_str() {
                        "True" => PyValue::Bool(true),
                        "False" => PyValue::Bool(false),
                        "None" => PyValue::Null,
                        _ => return None,
                    }
                }
            }
            _ => return None,
        };
        value = self.parse_complex_combination(value)?;
        Some(value)
    }

    /// `ast.literal_eval` accepts `1+2j`-style combinations only when the
    /// right operand is a complex (imaginary) literal.
    fn parse_complex_combination(&mut self, value: PyValue) -> Option<PyValue> {
        let left = match &value {
            PyValue::Int(_) | PyValue::Float(_) => py_value_as_f64(&value)?,
            _ => return Some(value),
        };
        let saved = self.pos;
        self.skip_whitespace();
        let operator = match self.peek() {
            Some(operator @ ('+' | '-')) => operator,
            _ => {
                self.pos = saved;
                return Some(value);
            }
        };
        self.bump()?;
        self.skip_whitespace();
        if matches!(self.peek(), Some('+' | '-')) {
            // `literal_eval` rejects a signed right operand (`1+-2j`).
            return None;
        }
        let right = self.parse_signed_numeric()?;
        let PyValue::Complex(right_real, right_imaginary) = right else {
            return None;
        };
        if operator == '+' {
            Some(PyValue::Complex(left + right_real, right_imaginary))
        } else {
            Some(PyValue::Complex(left - right_real, -right_imaginary))
        }
    }

    fn parse_signed_numeric(&mut self) -> Option<PyValue> {
        self.skip_whitespace();
        let operator = if matches!(self.peek(), Some('+' | '-')) {
            self.bump()?
        } else {
            '+'
        };
        self.skip_whitespace();
        let value = match self.peek()? {
            '(' => self.parse_parenthesized()?,
            c if c.is_ascii_digit()
                || (c == '.' && self.peek_at(1).is_some_and(|next| next.is_ascii_digit())) =>
            {
                self.parse_number()?
            }
            _ => return None,
        };
        if operator == '+' {
            return Some(value);
        }
        match value {
            PyValue::Int(text) => {
                if text == "0" {
                    Some(PyValue::Int(text))
                } else if let Some(rest) = text.strip_prefix('-') {
                    Some(PyValue::Int(rest.to_owned()))
                } else {
                    Some(PyValue::Int(format!("-{text}")))
                }
            }
            PyValue::Float(number) => Some(PyValue::Float(-number)),
            PyValue::Complex(real, imaginary) => Some(PyValue::Complex(-real, -imaginary)),
            _ => None,
        }
    }

    fn parse_identifier(&mut self) -> Option<String> {
        let start = self.pos;
        while self.peek().is_some_and(|c| c.is_alphanumeric() || c == '_') {
            self.pos += 1;
        }
        if start == self.pos {
            return None;
        }
        Some(self.chars[start..self.pos].iter().collect())
    }

    fn parse_list(&mut self) -> Option<PyValue> {
        self.bump()?;
        let mut items = Vec::new();
        self.skip_whitespace();
        if self.eat(']') {
            return Some(PyValue::List(items));
        }
        loop {
            items.push(self.parse_value()?);
            self.skip_whitespace();
            if self.eat(']') {
                break;
            }
            if !self.eat(',') {
                return None;
            }
            self.skip_whitespace();
            if self.eat(']') {
                break;
            }
        }
        Some(PyValue::List(items))
    }

    fn parse_parenthesized(&mut self) -> Option<PyValue> {
        self.bump()?;
        self.skip_whitespace();
        if self.eat(')') {
            return Some(PyValue::Tuple(Vec::new()));
        }
        let first = self.parse_value()?;
        self.skip_whitespace();
        if self.eat(')') {
            return Some(first);
        }
        if !self.eat(',') {
            return None;
        }
        let mut items = vec![first];
        loop {
            self.skip_whitespace();
            if self.eat(')') {
                break;
            }
            items.push(self.parse_value()?);
            self.skip_whitespace();
            if self.eat(')') {
                break;
            }
            if !self.eat(',') {
                return None;
            }
        }
        Some(PyValue::Tuple(items))
    }

    fn parse_brace(&mut self) -> Option<PyValue> {
        self.bump()?;
        self.skip_whitespace();
        if self.eat('}') {
            return Some(PyValue::Dict(Vec::new()));
        }
        let first = self.parse_value()?;
        self.skip_whitespace();
        if self.eat(':') {
            let mut entries = Vec::new();
            let mut key = first;
            loop {
                let item = self.parse_value()?;
                entries.push((key, item));
                self.skip_whitespace();
                if self.eat('}') {
                    break;
                }
                if !self.eat(',') {
                    return None;
                }
                self.skip_whitespace();
                if self.eat('}') {
                    break;
                }
                key = self.parse_value()?;
                self.skip_whitespace();
                if !self.eat(':') {
                    return None;
                }
            }
            return Some(PyValue::Dict(entries));
        }
        let mut items = vec![first];
        loop {
            if self.eat('}') {
                break;
            }
            if !self.eat(',') {
                return None;
            }
            self.skip_whitespace();
            if self.eat('}') {
                break;
            }
            items.push(self.parse_value()?);
            self.skip_whitespace();
        }
        Some(PyValue::Set(items))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StringKind {
    Str,
    Bytes,
}

impl LiteralParser {
    fn parse_number(&mut self) -> Option<PyValue> {
        if self.peek() == Some('0')
            && matches!(self.peek_at(1), Some('x' | 'X' | 'o' | 'O' | 'b' | 'B'))
        {
            let radix = match self.peek_at(1)? {
                'x' | 'X' => 16,
                'o' | 'O' => 8,
                _ => 2,
            };
            self.pos += 2;
            if self.peek() == Some('_')
                && self
                    .peek_at(1)
                    .and_then(|c| c.to_digit(radix))
                    .is_some_and(|digit| digit < radix)
            {
                self.pos += 1;
            }
            let run = self.consume_radix_run(radix);
            if !valid_digit_run_radix(&run, radix) {
                return None;
            }
            let cleaned: String = run.chars().filter(|&c| c != '_').collect();
            return Some(PyValue::Int(convert_base_to_decimal(&cleaned, radix)));
        }

        let int_run = self.consume_digit_run();
        let mut fractional_run = String::new();
        let mut has_fraction = false;
        if self.peek() == Some('.') {
            self.pos += 1;
            has_fraction = true;
            fractional_run = self.consume_digit_run();
        }
        let mut exponent = String::new();
        let mut has_exponent = false;
        if matches!(self.peek(), Some('e' | 'E')) {
            self.pos += 1;
            has_exponent = true;
            let sign = if matches!(self.peek(), Some('+' | '-')) {
                let sign = self.bump()?;
                sign.to_string()
            } else {
                String::new()
            };
            let exponent_run = self.consume_digit_run();
            if !valid_digit_run(&exponent_run) {
                return None;
            }
            let cleaned: String = exponent_run.chars().filter(|&c| c != '_').collect();
            exponent = format!("e{sign}{cleaned}");
        }
        let imaginary = if matches!(self.peek(), Some('j' | 'J')) {
            self.pos += 1;
            true
        } else {
            false
        };
        if !int_run.is_empty() && !valid_digit_run(&int_run) {
            return None;
        }
        if has_fraction && !fractional_run.is_empty() && !valid_digit_run(&fractional_run) {
            return None;
        }
        if int_run.is_empty() && fractional_run.is_empty() {
            return None;
        }
        if has_fraction && int_run.is_empty() && has_exponent && fractional_run.is_empty() {
            return None;
        }
        let cleaned_int: String = int_run.chars().filter(|&c| c != '_').collect();
        let cleaned_fraction: String = fractional_run.chars().filter(|&c| c != '_').collect();
        if imaginary {
            let text = if has_fraction || has_exponent {
                format!(
                    "{}.{}{exponent}",
                    if cleaned_int.is_empty() {
                        "0"
                    } else {
                        &cleaned_int
                    },
                    if cleaned_fraction.is_empty() {
                        "0"
                    } else {
                        &cleaned_fraction
                    }
                )
            } else {
                cleaned_int.clone()
            };
            let magnitude: f64 = text.parse().ok()?;
            return Some(PyValue::Complex(0.0, magnitude));
        }
        if has_fraction || has_exponent {
            let text = format!(
                "{}.{}{exponent}",
                if cleaned_int.is_empty() {
                    "0"
                } else {
                    &cleaned_int
                },
                cleaned_fraction
            );
            let number: f64 = text.parse().ok()?;
            return Some(PyValue::Float(number));
        }
        if cleaned_int.len() > 1
            && cleaned_int.starts_with('0')
            && cleaned_int.chars().any(|c| c != '0')
        {
            return None;
        }
        let normalized = cleaned_int.trim_start_matches('0');
        Some(PyValue::Int(if normalized.is_empty() {
            "0".to_owned()
        } else {
            normalized.to_owned()
        }))
    }

    fn consume_digit_run(&mut self) -> String {
        let mut run = String::new();
        while self.peek().is_some_and(|c| c.is_ascii_digit() || c == '_') {
            match self.bump() {
                Some(c) => run.push(c),
                None => break,
            }
        }
        run
    }

    fn consume_radix_run(&mut self, radix: u32) -> String {
        let mut run = String::new();
        while self
            .peek()
            .is_some_and(|c| c == '_' || c.to_digit(radix).is_some_and(|digit| digit < radix))
        {
            match self.bump() {
                Some(c) => run.push(c),
                None => break,
            }
        }
        run
    }

    /// Try to parse a string token when the current position holds a string
    /// prefix followed by a quote. Restores the position and returns `None`
    /// when the text is an ordinary identifier instead.
    fn try_parse_string_token_prefix(&mut self) -> Option<PyValue> {
        let saved = self.pos;
        match self.parse_string_literal() {
            Some(value) => Some(value),
            None => {
                self.pos = saved;
                None
            }
        }
    }

    fn parse_string_literal(&mut self) -> Option<PyValue> {
        let mut kind_and_raw = self.parse_string_prefix()?;
        let mut value = self.parse_one_string_token(kind_and_raw)?;
        loop {
            let saved = self.pos;
            self.skip_whitespace();
            let Some(next_kind_and_raw) = self.peek_string_prefix() else {
                self.pos = saved;
                break;
            };
            if next_kind_and_raw.0 != kind_and_raw.0 {
                self.pos = saved;
                break;
            }
            kind_and_raw = next_kind_and_raw;
            let next = self.parse_one_string_token(kind_and_raw)?;
            value = match (value, next) {
                (PyValue::Str(left), PyValue::Str(right)) => PyValue::Str(format!("{left}{right}")),
                (PyValue::Bytes(mut left), PyValue::Bytes(right)) => {
                    left.extend(right);
                    PyValue::Bytes(left)
                }
                _ => return None,
            };
        }
        Some(value)
    }

    /// Consume a string prefix if present. Returns `(kind, raw)`.
    fn parse_string_prefix(&mut self) -> Option<(StringKind, bool)> {
        if matches!(self.peek(), Some('\'' | '"')) {
            return Some((StringKind::Str, false));
        }
        let mut letters = String::new();
        for _ in 0..2 {
            match self.peek() {
                Some(c @ ('r' | 'R' | 'b' | 'B' | 'u' | 'U')) => {
                    letters.push(c.to_ascii_lowercase());
                    self.pos += 1;
                }
                _ => break,
            }
        }
        if letters.is_empty() || !matches!(self.peek(), Some('\'' | '"')) {
            return None;
        }
        match letters.as_str() {
            "r" => Some((StringKind::Str, true)),
            "b" => Some((StringKind::Bytes, false)),
            "u" => Some((StringKind::Str, false)),
            "rb" | "br" => Some((StringKind::Bytes, true)),
            _ => None,
        }
    }

    fn peek_string_prefix(&self) -> Option<(StringKind, bool)> {
        if matches!(self.peek(), Some('\'' | '"')) {
            return Some((StringKind::Str, false));
        }
        let mut letters = String::new();
        for offset in 0..2 {
            match self.peek_at(offset) {
                Some(c @ ('r' | 'R' | 'b' | 'B' | 'u' | 'U')) => {
                    letters.push(c.to_ascii_lowercase());
                }
                _ => break,
            }
        }
        if letters.is_empty() {
            return None;
        }
        let after = letters.len();
        if !matches!(self.peek_at(after), Some('\'' | '"')) {
            return None;
        }
        match letters.as_str() {
            "r" => Some((StringKind::Str, true)),
            "b" => Some((StringKind::Bytes, false)),
            "u" => Some((StringKind::Str, false)),
            "rb" | "br" => Some((StringKind::Bytes, true)),
            _ => None,
        }
    }

    fn parse_one_string_token(&mut self, kind_and_raw: (StringKind, bool)) -> Option<PyValue> {
        let (kind, raw) = kind_and_raw;
        // Skip any prefix not already consumed by peek_string_prefix callers:
        // parse_string_prefix has consumed it in the primary path, while the
        // concatenation path consumes it below through this same helper.
        if !matches!(self.peek(), Some('\'' | '"')) {
            self.parse_string_prefix()?;
        }
        let quote = self.bump()?;
        let triple = self.peek() == Some(quote) && self.peek_at(1) == Some(quote);
        if triple {
            self.pos += 2;
        }
        let mut text = String::new();
        let mut bytes: Vec<u8> = Vec::new();
        loop {
            let current = self.peek()?;
            if triple {
                if current == quote
                    && self.peek_at(1) == Some(quote)
                    && self.peek_at(2) == Some(quote)
                {
                    self.pos += 3;
                    break;
                }
            } else if current == quote {
                self.pos += 1;
                break;
            }
            if !triple && (current == '\n' || current == '\r') {
                return None;
            }
            if current == '\\' {
                self.pos += 1;
                if raw {
                    let escaped = self.bump()?;
                    append_string_char(kind, &mut text, &mut bytes, '\\')?;
                    append_string_char(kind, &mut text, &mut bytes, escaped)?;
                    continue;
                }
                self.parse_escape(kind, &mut text, &mut bytes)?;
                continue;
            }
            self.pos += 1;
            append_string_char(kind, &mut text, &mut bytes, current)?;
        }
        match kind {
            StringKind::Str => Some(PyValue::Str(text)),
            StringKind::Bytes => Some(PyValue::Bytes(bytes)),
        }
    }

    fn parse_escape(
        &mut self,
        kind: StringKind,
        text: &mut String,
        bytes: &mut Vec<u8>,
    ) -> Option<()> {
        let escaped = self.bump()?;
        match escaped {
            '\n' => Some(()),
            '\r' => {
                if self.peek() == Some('\n') {
                    self.pos += 1;
                }
                Some(())
            }
            'n' => append_string_char(kind, text, bytes, '\n'),
            'r' => append_string_char(kind, text, bytes, '\r'),
            't' => append_string_char(kind, text, bytes, '\t'),
            'b' => append_string_char(kind, text, bytes, '\u{0008}'),
            'f' => append_string_char(kind, text, bytes, '\u{000c}'),
            'v' => append_string_char(kind, text, bytes, '\u{000b}'),
            'a' => append_string_char(kind, text, bytes, '\u{0007}'),
            '\\' | '\'' | '"' => append_string_char(kind, text, bytes, escaped),
            '0'..='7' => {
                let mut value = escaped.to_digit(8)?;
                for _ in 0..2 {
                    match self.peek().and_then(|c| c.to_digit(8)) {
                        Some(digit) => {
                            value = value * 8 + digit;
                            self.pos += 1;
                        }
                        None => break,
                    }
                }
                match kind {
                    StringKind::Str => {
                        let c = char::from_u32(value)?;
                        text.push(c);
                        Some(())
                    }
                    StringKind::Bytes => {
                        bytes.push((value % 256) as u8);
                        Some(())
                    }
                }
            }
            'x' => {
                let value = self.parse_hex_escape(2)?;
                match kind {
                    StringKind::Str => {
                        text.push(char::from_u32(value)?);
                        Some(())
                    }
                    StringKind::Bytes => {
                        bytes.push(value as u8);
                        Some(())
                    }
                }
            }
            'u' => {
                if kind == StringKind::Bytes {
                    return None;
                }
                let value = self.parse_hex_escape(4)?;
                text.push(char::from_u32(value)?);
                Some(())
            }
            'U' => {
                if kind == StringKind::Bytes {
                    return None;
                }
                let value = self.parse_hex_escape(8)?;
                text.push(char::from_u32(value)?);
                Some(())
            }
            // Named escapes (\N{...}) have no table here; failing the literal
            // makes the caller fall back to repr(raw) like other syntax errors.
            'N' => None,
            other => {
                append_string_char(kind, text, bytes, '\\')?;
                append_string_char(kind, text, bytes, other)
            }
        }
    }

    fn parse_hex_escape(&mut self, digits: usize) -> Option<u32> {
        let mut value = 0u32;
        for _ in 0..digits {
            let digit = self.bump()?.to_digit(16)?;
            value = value * 16 + digit;
        }
        Some(value)
    }
}

fn append_string_char(
    kind: StringKind,
    text: &mut String,
    bytes: &mut Vec<u8>,
    c: char,
) -> Option<()> {
    match kind {
        StringKind::Str => {
            text.push(c);
            Some(())
        }
        StringKind::Bytes => {
            if c.is_ascii() {
                bytes.push(c as u8);
                Some(())
            } else {
                None
            }
        }
    }
}

fn py_value_as_f64(value: &PyValue) -> Option<f64> {
    match value {
        PyValue::Int(text) => text.parse::<f64>().ok(),
        PyValue::Float(number) => Some(*number),
        _ => None,
    }
}

fn convert_base_to_decimal(digits: &str, radix: u32) -> String {
    let mut decimal: Vec<u32> = vec![0];
    for c in digits.chars() {
        let digit = c.to_digit(radix).unwrap_or(0);
        let mut carry = digit;
        for slot in &mut decimal {
            let current = *slot * radix + carry;
            *slot = current % 10;
            carry = current / 10;
        }
        while carry > 0 {
            decimal.push(carry % 10);
            carry /= 10;
        }
    }
    let mut rendered: String = decimal
        .iter()
        .rev()
        .map(|d| char::from_digit(*d, 10).unwrap_or('0'))
        .collect();
    if rendered.is_empty() {
        rendered.push('0');
    }
    rendered
}

fn py_repr(value: &PyValue) -> String {
    match value {
        PyValue::Null => "None".to_owned(),
        PyValue::Bool(true) => "True".to_owned(),
        PyValue::Bool(false) => "False".to_owned(),
        PyValue::Int(text) => text.clone(),
        PyValue::Float(number) => python_float_repr(*number),
        PyValue::Complex(real, imaginary) => python_complex_repr(*real, *imaginary),
        PyValue::Str(text) => python_repr_str(text),
        PyValue::Bytes(bytes) => python_repr_bytes(bytes),
        PyValue::Tuple(items) => {
            let mut rendered = String::from("(");
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    rendered.push_str(", ");
                }
                rendered.push_str(&py_repr(item));
            }
            if items.len() == 1 {
                rendered.push(',');
            }
            rendered.push(')');
            rendered
        }
        PyValue::List(items) => {
            let parts: Vec<String> = items.iter().map(py_repr).collect();
            format!("[{}]", parts.join(", "))
        }
        PyValue::Set(items) => {
            if items.is_empty() {
                "set()".to_owned()
            } else {
                let parts: Vec<String> = items.iter().map(py_repr).collect();
                format!("{{{}}}", parts.join(", "))
            }
        }
        PyValue::Dict(entries) => {
            let parts: Vec<String> = entries
                .iter()
                .map(|(key, item)| format!("{}: {}", py_repr(key), py_repr(item)))
                .collect();
            format!("{{{}}}", parts.join(", "))
        }
        PyValue::Ellipsis => "Ellipsis".to_owned(),
    }
}

fn python_complex_repr(real: f64, imaginary: f64) -> String {
    let imaginary_text = complex_float_text(imaginary);
    if real != 0.0 || real.is_sign_negative() {
        let real_text = complex_float_text(real);
        if imaginary.is_sign_negative() {
            format!("({real_text}{imaginary_text}j)")
        } else {
            format!("({real_text}+{imaginary_text}j)")
        }
    } else {
        format!("{imaginary_text}j")
    }
}

fn complex_float_text(value: f64) -> String {
    let text = python_float_repr(value);
    text.strip_suffix(".0").unwrap_or(&text).to_owned()
}

/// Format a float the way Python's `repr` does, using Rust's shortest
/// round-trip decimal digits (`{:e}`) and Python's fixed/scientific switch.
fn python_float_repr(value: f64) -> String {
    if value.is_nan() {
        return "nan".to_owned();
    }
    if value.is_infinite() {
        return if value.is_sign_negative() {
            "-inf".to_owned()
        } else {
            "inf".to_owned()
        };
    }
    if value == 0.0 {
        return if value.is_sign_negative() {
            "-0.0".to_owned()
        } else {
            "0.0".to_owned()
        };
    }
    let scientific = format!("{value:e}");
    let (sign, unsigned) = match scientific.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", scientific.as_str()),
    };
    let (mantissa, exponent_text) = unsigned.split_once('e').unwrap_or((unsigned, "0"));
    let exponent: i32 = exponent_text.parse().unwrap_or(0);
    let digits: String = mantissa.chars().filter(|&c| c != '.').collect();
    if !(-4..16).contains(&exponent) {
        let mut mantissa_text = String::new();
        mantissa_text.push_str(&digits[..1]);
        if digits.len() > 1 {
            mantissa_text.push('.');
            mantissa_text.push_str(&digits[1..]);
        }
        let exponent_sign = if exponent < 0 { "-" } else { "+" };
        return format!("{sign}{mantissa_text}e{exponent_sign}{:02}", exponent.abs());
    }
    let decimal_digits = exponent + 1;
    let mut rendered = String::from(sign);
    if decimal_digits <= 0 {
        rendered.push_str("0.");
        for _ in 0..-decimal_digits {
            rendered.push('0');
        }
        rendered.push_str(&digits);
    } else if (decimal_digits as usize) >= digits.len() {
        rendered.push_str(&digits);
        for _ in 0..(decimal_digits as usize - digits.len()) {
            rendered.push('0');
        }
        rendered.push_str(".0");
    } else {
        let split = decimal_digits as usize;
        rendered.push_str(&digits[..split]);
        rendered.push('.');
        rendered.push_str(&digits[split..]);
    }
    rendered
}

fn python_repr_str(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut rendered = String::new();
    rendered.push(quote);
    for c in text.chars() {
        match c {
            '\\' => rendered.push_str("\\\\"),
            c if c == quote => {
                rendered.push('\\');
                rendered.push(c);
            }
            '\n' => rendered.push_str("\\n"),
            '\r' => rendered.push_str("\\r"),
            '\t' => rendered.push_str("\\t"),
            c if is_python_printable(c) => rendered.push(c),
            c => push_python_escape(&mut rendered, c),
        }
    }
    rendered.push(quote);
    rendered
}

fn python_repr_bytes(bytes: &[u8]) -> String {
    let contains_single = bytes.contains(&b'\'');
    let contains_double = bytes.contains(&b'"');
    let quote = if contains_single && !contains_double {
        b'"'
    } else {
        b'\''
    };
    let mut rendered = String::from("b");
    rendered.push(quote as char);
    for &byte in bytes {
        match byte {
            b'\\' => rendered.push_str("\\\\"),
            b'\n' => rendered.push_str("\\n"),
            b'\r' => rendered.push_str("\\r"),
            b'\t' => rendered.push_str("\\t"),
            b if b == quote => {
                rendered.push('\\');
                rendered.push(quote as char);
            }
            0x20..=0x7e => rendered.push(byte as char),
            b => rendered.push_str(&format!("\\x{b:02x}")),
        }
    }
    rendered.push(quote as char);
    rendered
}

fn is_python_printable(c: char) -> bool {
    if c == ' ' {
        return true;
    }
    if c.is_control() || c.is_whitespace() {
        return false;
    }
    let code = c as u32;
    // Format characters, line/paragraph separators, soft hyphen, the BOM and
    // private-use characters are non-printable in Python's `str.isprintable`.
    !(matches!(code, 0x00ad | 0x061c | 0x180e | 0x200b..=0x200f | 0x2028 | 0x2029 | 0x2060..=0x2064 | 0x2066..=0x206f | 0xfeff | 0xfff9..=0xfffb)
        || (0xe000..=0xf8ff).contains(&code)
        || (0xf0000..=0xffffd).contains(&code)
        || (0x100000..=0x10fffd).contains(&code))
}

fn push_python_escape(rendered: &mut String, c: char) {
    let code = c as u32;
    if code <= 0xff {
        rendered.push_str(&format!("\\x{code:02x}"));
    } else if code <= 0xffff {
        rendered.push_str(&format!("\\u{code:04x}"));
    } else {
        rendered.push_str(&format!("\\U{code:08x}"));
    }
}

fn python_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => {
            if let Some(integer) = number.as_i64() {
                integer != 0
            } else if let Some(unsigned) = number.as_u64() {
                unsigned != 0
            } else {
                number.as_f64().is_some_and(|float| float != 0.0)
            }
        }
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(items) => !items.is_empty(),
    }
}

fn python_str(value: &Value) -> String {
    match value {
        Value::Null => "None".to_owned(),
        Value::Bool(true) => "True".to_owned(),
        Value::Bool(false) => "False".to_owned(),
        Value::Number(number) => {
            if let Some(integer) = number.as_i64() {
                integer.to_string()
            } else if let Some(unsigned) = number.as_u64() {
                unsigned.to_string()
            } else {
                python_float_repr(number.as_f64().unwrap_or(0.0))
            }
        }
        Value::String(text) => text.clone(),
        Value::Array(_) | Value::Object(_) => python_repr_json(value),
    }
}

fn python_repr_json(value: &Value) -> String {
    match value {
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(python_repr_json).collect();
            format!("[{}]", parts.join(", "))
        }
        Value::Object(items) => {
            let parts: Vec<String> = items
                .iter()
                .map(|(key, item)| format!("{}: {}", python_repr_str(key), python_repr_json(item)))
                .collect();
            format!("{{{}}}", parts.join(", "))
        }
        Value::String(_) | Value::Bool(_) | Value::Null => {
            // `str()` and `repr()` coincide for scalars other than strings.
            if matches!(value, Value::String(_)) {
                python_repr_str(value.as_str().unwrap_or(""))
            } else {
                python_str(value)
            }
        }
        Value::Number(_) => python_str(value),
    }
}

/// The equivalent of `str(schedule.get(key) or fallback)` in Python.
fn schedule_str(schedule: &Value, key: &str, fallback: &str) -> String {
    match schedule.get(key) {
        Some(value) if python_truthy(value) => python_str(value),
        _ => fallback.to_owned(),
    }
}

/// Parse an integer the way Python's `int(text)` does for schedule fields,
/// saturating at the `i64` bounds instead of using arbitrary precision.
fn parse_python_int_str(text: &str) -> Option<i64> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (negative, digits) = match trimmed.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => match trimmed.strip_prefix('+') {
            Some(rest) => (false, rest),
            None => (false, trimmed),
        },
    };
    if digits.is_empty()
        || digits.starts_with('_')
        || digits.ends_with('_')
        || digits.contains("__")
    {
        return None;
    }
    let mut magnitude: i128 = 0;
    for c in digits.chars() {
        if c == '_' {
            continue;
        }
        let digit = c.to_digit(10)? as i128;
        magnitude = magnitude.saturating_mul(10).saturating_add(digit);
        if magnitude > i64::MAX as i128 {
            magnitude = i64::MAX as i128 + 1;
        }
    }
    let signed = if negative { -magnitude } else { magnitude };
    Some(signed.clamp(i64::MIN as i128, i64::MAX as i128) as i64)
}

fn python_int_for_interval(value: &Value) -> Option<i64> {
    match value {
        Value::Bool(flag) => Some(i64::from(*flag)),
        Value::Number(number) => {
            if let Some(integer) = number.as_i64() {
                Some(integer)
            } else if let Some(unsigned) = number.as_u64() {
                Some(i64::try_from(unsigned).unwrap_or(i64::MAX))
            } else {
                let float = number.as_f64()?;
                if float.is_finite() {
                    Some(float as i64)
                } else {
                    None
                }
            }
        }
        Value::String(text) => parse_python_int_str(text),
        _ => None,
    }
}

fn schedule_interval_minutes(schedule: &Value) -> i64 {
    let minutes = match schedule.get("interval_minutes") {
        Some(value) if python_truthy(value) => python_int_for_interval(value).unwrap_or(60),
        _ => 60,
    };
    minutes.clamp(1, 10080)
}

fn schedule_weekdays(schedule: &Value) -> BTreeSet<i64> {
    let text = schedule_str(schedule, "weekdays", "0");
    let mut weekdays: BTreeSet<i64> = text
        .split(',')
        .filter_map(|part| match part.trim().to_ascii_lowercase().as_str() {
            "mon" | "monday" => Some(0),
            "tue" | "tuesday" => Some(1),
            "wed" | "wednesday" => Some(2),
            "thu" | "thursday" => Some(3),
            "fri" | "friday" => Some(4),
            "sat" | "saturday" => Some(5),
            "sun" | "sunday" => Some(6),
            number => parse_python_int_str(number),
        })
        .filter(|day| (0..=6).contains(day))
        .collect();
    if weekdays.is_empty() {
        weekdays.insert(0);
    }
    weekdays
}

fn local_from_timestamp(timestamp: f64) -> DateTime<Local> {
    if !timestamp.is_finite() {
        return Local::now();
    }
    let seconds = timestamp.floor();
    let mut whole_seconds = seconds as i64;
    let mut nanoseconds = ((timestamp - seconds) * 1_000_000_000.0).round() as u32;
    if nanoseconds >= 1_000_000_000 {
        nanoseconds -= 1_000_000_000;
        whole_seconds += 1;
    }
    Local
        .timestamp_opt(whole_seconds, nanoseconds)
        .earliest()
        .unwrap_or_else(Local::now)
}

fn timestamp_to_f64(moment: &DateTime<impl TimeZone>) -> f64 {
    moment.timestamp() as f64 + f64::from(moment.timestamp_subsec_nanos()) / 1_000_000_000.0
}

/// Calculate the next occurrence strictly after `now`.
///
/// `schedule` mirrors the Python `dict[str, object]`: missing or falsy values
/// fall back to a daily 02:00 schedule, malformed interval/time/weekday
/// values fall back the way the Python implementation does.
pub fn next_schedule_time(schedule: &Value, now: Option<f64>) -> f64 {
    let moment = match now {
        Some(timestamp) => local_from_timestamp(timestamp),
        None => Local::now(),
    };
    next_schedule_time_with(schedule, moment, |date| {
        Local.from_local_datetime(&date).earliest()
    })
}

fn next_schedule_time_with<Tz: TimeZone>(
    schedule: &Value,
    moment: DateTime<Tz>,
    resolve: impl Fn(NaiveDateTime) -> Option<DateTime<Tz>>,
) -> f64 {
    let frequency = schedule_str(schedule, "frequency", "daily").to_lowercase();
    if frequency == "interval" {
        let minutes = schedule_interval_minutes(schedule);
        let fallback = timestamp_to_f64(&moment) + (minutes as f64) * 60.0;
        return match moment.checked_add_signed(TimeDelta::minutes(minutes)) {
            Some(candidate) => timestamp_to_f64(&candidate),
            None => fallback,
        };
    }

    let time_text = schedule_str(schedule, "time_of_day", "02:00");
    let (hour, minute) = parse_time_of_day(&time_text);
    let weekdays = (frequency == "weekly").then(|| schedule_weekdays(schedule));
    // Work in calendar dates so a daylight-saving change cannot move the
    // scheduled wall time. Allow a second week if the first slot does not exist.
    for offset in 0..=14 {
        let Some(date) = moment.date_naive().checked_add_days(Days::new(offset)) else {
            break;
        };
        let weekday = i64::from(date.weekday().num_days_from_monday());
        if weekdays
            .as_ref()
            .is_some_and(|days| !days.contains(&weekday))
        {
            continue;
        }
        if let Some(candidate) = date.and_hms_opt(hour, minute, 0).and_then(&resolve)
            && candidate > moment
        {
            return timestamp_to_f64(&candidate);
        }
    }
    timestamp_to_f64(&moment) + 86_400.0
}

fn parse_time_of_day(time_text: &str) -> (u32, u32) {
    let mut parts = time_text.splitn(2, ':');
    let parsed = match (parts.next(), parts.next()) {
        (Some(hour_text), Some(minute_text)) => {
            match (
                parse_python_int_str(hour_text),
                parse_python_int_str(minute_text),
            ) {
                (Some(hour), Some(minute)) => Some((hour, minute)),
                _ => None,
            }
        }
        _ => None,
    };
    let (hour, minute) = parsed.unwrap_or((2, 0));
    (hour.clamp(0, 23) as u32, minute.clamp(0, 59) as u32)
}

#[cfg(test)]
mod tests {
    use chrono::{TimeZone, Timelike};
    use serde_json::json;

    use super::*;

    fn option(flag: &str, description: &str, requires_value: bool) -> HelpOption {
        (flag.to_owned(), description.to_owned(), requires_value)
    }

    #[test]
    fn fallback_catalog_uses_supported_http_timeout_flag() {
        let flags: Vec<&str> = FALLBACK_OPTIONS.iter().map(|entry| entry.0).collect();
        assert!(flags.contains(&"--http-timeout"));
        assert!(!flags.contains(&"--timeout"));
    }

    #[test]
    fn help_catalog_falls_back_when_output_is_empty() {
        let expected: Vec<HelpOption> = FALLBACK_OPTIONS
            .iter()
            .map(|(flag, description, requires_value)| {
                (
                    (*flag).to_owned(),
                    (*description).to_owned(),
                    *requires_value,
                )
            })
            .collect();
        assert_eq!(parse_help_options(""), expected);
    }

    #[test]
    fn visual_filter_quotes_strings_and_preserves_numbers() {
        let expression = build_filter_expression(
            [
                ("extension", "in", "(\"jpg\", \"png\")"),
                ("width", ">=", "1920"),
                ("artist", "==", "alice"),
            ],
            "and",
        )
        .expect("valid rules");
        assert_eq!(
            expression,
            "extension in ('jpg', 'png') and width >= 1920 and artist == 'alice'"
        );
        assert_eq!(
            build_filter_expression([("id", "in", "1,2")], "and"),
            Ok("id in (1, 2)".into())
        );
    }

    #[test]
    fn help_description_continuation_does_not_become_a_new_option() {
        let options = parse_help_options(
            "  --print-to-file EVENT FILE\n                              Append FORMAT during EVENT to FILE ...\n  --exec CMD\n                              Like --print-to-file, but downloads files as well\n",
        );
        let print = options
            .iter()
            .find(|item| item.0 == "--print-to-file")
            .expect("option");
        assert_eq!(print.1, "Append FORMAT during EVENT to FILE ...");
        let exec = options
            .iter()
            .find(|item| item.0 == "--exec")
            .expect("option");
        assert_eq!(exec.1, "Like --print-to-file, but downloads files as well");
        assert!(!options.iter().any(|item| item.0 == "--Print-to-file"));
    }

    #[test]
    fn flag_and_description_split_matches_the_python_regex() {
        assert_eq!(
            split_flag_and_description("  --foo  bar"),
            Some(("--foo", "bar"))
        );
        assert_eq!(split_flag_and_description("  --foo bar"), None);
        // Wrapped prose lines match with a one-space flag blob, exactly like
        // `^\s{2,}(.+?)\s{2,}(\S.*)$`; this is what keeps them continuations.
        assert_eq!(
            split_flag_and_description("        wrapped text"),
            Some((" ", "wrapped text"))
        );
        assert_eq!(split_flag_and_description("     x"), Some((" ", "x")));
        assert_eq!(split_flag_and_description("    x"), None);
        assert_eq!(split_flag_and_description("  "), None);
        assert_eq!(split_flag_and_description("  --foo  "), None);
        assert_eq!(
            split_flag_and_description("  --foo  bar  baz"),
            Some(("--foo", "bar  baz"))
        );
    }

    #[test]
    fn visual_filter_rejects_code_like_field() {
        let error = build_filter_expression([("__import__('os')", "==", "1")], "and")
            .expect_err("code-like field must be rejected");
        assert!(error.starts_with("Invalid metadata field:"));
    }

    #[test]
    fn visual_filter_rejects_arithmetic_and_malformed_fields() {
        for field in [
            "width-height",
            "metadata[",
            "metadata]",
            "metadata..width",
            "metadata.__class__",
            "a[True]",
            "a[None]",
            "and",
        ] {
            let error = build_filter_expression([(field, "==", "1")], "and")
                .expect_err("malformed field must be rejected");
            assert!(
                error.starts_with("Invalid metadata field"),
                "{field}: {error}"
            );
        }
        assert_eq!(
            build_filter_expression([("items[-1]", "==", "last")], "and").expect("indexed field"),
            "items[-1] == 'last'"
        );
    }

    #[test]
    fn visual_filter_accepts_decimal_ids_with_leading_zeroes() {
        for (raw, expected) in [("001", "id == 1"), ("-001", "id == -1"), ("08", "id == 8")] {
            assert_eq!(
                build_filter_expression([("id", "==", raw)], "and").expect("decimal id"),
                expected
            );
        }
    }

    #[test]
    fn filter_overflow_does_not_generate_an_undefined_inf_name() {
        for value in ["1e309", "[1e309]", "(1, 1e309)"] {
            let error = build_filter_expression([("width", ">", value)], "and")
                .expect_err("non-finite filter values must be rejected");
            assert_eq!(error, "Numeric values must be finite", "{value}");
        }
    }

    #[test]
    fn visual_filter_contains_operator_and_empty_rule_skip() {
        let expression =
            build_filter_expression([("", "==", ""), ("name", "contains", "bob")], "or")
                .expect("contains rule");
        assert_eq!(expression, "'bob' in name");
        assert_eq!(
            build_filter_expression([("", "==", "")], "and").expect("empty rules"),
            ""
        );
    }

    #[test]
    fn visual_filter_rejects_unknown_operator_and_missing_value() {
        assert_eq!(
            build_filter_expression([("width", "~~", "1")], "and").expect_err("bad operator"),
            "Unsupported operator: ~~"
        );
        assert_eq!(
            build_filter_expression([("width", ">", "  ")], "and").expect_err("missing value"),
            "A value is required for width"
        );
    }

    #[test]
    fn filter_values_format_numbers_like_python() {
        for (raw, expected) in [
            ("true", "flag == True"),
            ("false", "flag == False"),
            ("none", "flag == None"),
            ("1e3", "flag == 1000.0"),
            ("0.1", "flag == 0.1"),
            ("1e16", "flag == 1e+16"),
            ("1e-5", "flag == 1e-05"),
            ("0x10", "flag == 16"),
            ("1_000", "flag == 1000"),
            ("nan", "flag == 'nan'"),
        ] {
            assert_eq!(
                build_filter_expression([("flag", "==", raw)], "and").expect("filter value"),
                expected,
                "{raw}"
            );
        }
    }

    #[test]
    fn help_catalog_tracks_installed_style_output() {
        let output = "\n  -R, --retries RETRIES     Maximum number of retries\n      --simulate            Do not download files\n      --print [EVENT:]FORMAT  Print a metadata value\n";
        let parsed = parse_help_options(output);
        assert!(parsed.contains(&option("--retries", "Maximum number of retries", true)));
        assert!(parsed.contains(&option("--simulate", "Do not download files", false)));
        assert!(parsed.contains(&option("--print", "Print a metadata value", true)));
    }

    #[test]
    fn help_catalog_keeps_wrapped_long_option_signatures() {
        let output = "\n  --cookies-from-browser BROWSER[/DOMAIN][+KEYRING][:PROFILE][::CONTAINER]\n                              Name of the browser to load cookies from\n";
        let parsed = parse_help_options(output);
        assert!(parsed.contains(&option(
            "--cookies-from-browser",
            "Name of the browser to load cookies from",
            true
        )));
    }

    #[test]
    fn help_catalog_does_not_require_fully_optional_value() {
        let output = "\n  --list-extractors [CATEGORIES]\n                              Print a list of extractor classes\n  -N, --print [EVENT:]FORMAT  Print a metadata value\n";
        let parsed = parse_help_options(output);
        assert!(parsed.contains(&option(
            "--list-extractors",
            "Print a list of extractor classes",
            false
        )));
        assert!(parsed.contains(&option("--print", "Print a metadata value", true)));
    }

    #[test]
    fn option_requires_value_distinguishes_metavariables() {
        assert!(option_requires_value("RETRIES"));
        assert!(option_requires_value("[EVENT:]FORMAT"));
        assert!(!option_requires_value("[CATEGORIES]"));
        assert!(!option_requires_value(""));
        assert!(!option_requires_value("  [A]  "));
    }

    #[test]
    fn deeply_nested_literal_is_rejected_instead_of_overflowing() {
        let nested = "[".repeat(100_000);
        assert!(parse_python_literal(&nested).is_none());
        // A shallow literal still parses.
        assert!(parse_python_literal("[[1], 2]").is_some());
    }

    #[test]
    fn daily_schedule_is_strictly_in_future() {
        let now = Local::now().timestamp() as f64;
        let result = next_schedule_time(
            &json!({"frequency": "daily", "time_of_day": "00:00"}),
            Some(now),
        );
        assert!(result > now);
        assert!(result - now <= 49.0 * 60.0 * 60.0);
    }

    #[test]
    fn wall_clock_schedule_keeps_its_hour_across_a_dst_gap() {
        let before = chrono::FixedOffset::west_opt(5 * 3600).expect("UTC-5");
        let after = chrono::FixedOffset::west_opt(4 * 3600).expect("UTC-4");
        let now = before
            .with_ymd_and_hms(2026, 3, 7, 18, 0, 0)
            .single()
            .expect("now");
        let transition = chrono::NaiveDate::from_ymd_opt(2026, 3, 8).expect("transition");
        let resolve = |time: NaiveDateTime| {
            if time.date() == transition && time.hour() == 2 {
                return None;
            }
            let offset = if time.date() < transition {
                before
            } else {
                after
            };
            offset.from_local_datetime(&time).single()
        };
        let daily = next_schedule_time_with(
            &json!({"frequency": "daily", "time_of_day": "02:30"}),
            now,
            resolve,
        );
        let weekly = next_schedule_time_with(
            &json!({"frequency": "weekly", "time_of_day": "02:30", "weekdays": "6"}),
            now,
            resolve,
        );
        let expected = |day| {
            after
                .with_ymd_and_hms(2026, 3, day, 2, 30, 0)
                .single()
                .expect("target")
        };
        assert_eq!(daily, timestamp_to_f64(&expected(9)));
        assert_eq!(weekly, timestamp_to_f64(&expected(15)));
    }

    #[test]
    fn weekly_schedule_tolerates_trailing_weekday_separator() {
        let monday = Local
            .with_ymd_and_hms(2026, 9, 7, 3, 0, 0)
            .single()
            .expect("valid local datetime");
        let result = next_schedule_time(
            &json!({"frequency": "weekly", "time_of_day": "02:00", "weekdays": "1,2,"}),
            Some(monday.timestamp() as f64),
        );
        let result_local = Local
            .timestamp_opt(result as i64, 0)
            .earliest()
            .expect("valid result");
        assert_eq!(result_local.weekday().number_from_monday() - 1, 1);
        assert_eq!(result_local.hour(), 2);
    }

    #[test]
    fn weekly_schedule_accepts_day_names_and_keeps_valid_days() {
        assert_eq!(
            schedule_weekdays(&json!({"weekdays": "4,Monday,thursday,unknown,6,"})),
            BTreeSet::from([0, 3, 4, 6])
        );
    }

    #[test]
    fn invalid_interval_falls_back_without_crashing() {
        let now = Local::now().timestamp() as f64;
        let result = next_schedule_time(
            &json!({"frequency": "interval", "interval_minutes": "not-a-number"}),
            Some(now),
        );
        assert!((result - now - 60.0 * 60.0).abs() < 1.0);
    }

    #[test]
    fn overflowing_interval_falls_back_without_crashing() {
        let now = Local::now().timestamp() as f64;
        // `json!(f64::INFINITY)` cannot be represented and becomes null, which
        // takes the same `or 60` fallback path as Python's OverflowError.
        let result = next_schedule_time(
            &json!({"frequency": "interval", "interval_minutes": f64::INFINITY}),
            Some(now),
        );
        assert!((result - now - 60.0 * 60.0).abs() < 1.0);
    }
}
