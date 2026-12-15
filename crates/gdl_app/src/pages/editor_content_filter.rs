//! Content filter editor view-model.
//!
//! Port of `gallery_dl_app/content_filter_editor.py`: choose file
//! extensions without asking beginners to write filter expressions.
//! Only the simple `extension in (...)` membership rule is recognized;
//! the expression is parsed textually and never evaluated.
//!
//! The Slint component lives in `ui/editor_content_filter.slint`
//! (`ContentFilterEditor` plus the `ContentFilterProps` global); this
//! module owns the logic, labels and help texts.

// Consumed by the Composer Site Config Studio host
// (`pages::composer::init_*_editor` + callback registration).

use serde_json::Value;

/// File extension groups offered by the editor (Python `FILE_TYPES`).
pub const FILE_TYPES: [(&str, &[&str]); 3] = [
    (
        "images",
        &[
            "jpg", "jpeg", "png", "gif", "webp", "avif", "bmp", "tif", "tiff", "heic", "heif",
        ],
    ),
    (
        "videos",
        &["mp4", "webm", "mkv", "mov", "m4v", "avi", "flv", "ts"],
    ),
    (
        "audio",
        &["mp3", "m4a", "ogg", "opus", "wav", "flac", "aac"],
    ),
];

fn tr(indonesian: bool, english: &'static str, indonesian_text: &'static str) -> &'static str {
    if indonesian { indonesian_text } else { english }
}

/// Extensions for a file-type key, if it is one of [`FILE_TYPES`].
pub fn file_type_items(key: &str) -> Option<&'static [&'static str]> {
    FILE_TYPES
        .iter()
        .find(|(name, _)| *name == key)
        .map(|(_, items)| *items)
}

fn valid_extension(text: &str) -> bool {
    (1..=12).contains(&text.chars().count())
        && text
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit())
}

fn same_extension_set(group: &[&str], extensions: &[String]) -> bool {
    let group: std::collections::BTreeSet<&str> = group.iter().copied().collect();
    let extensions: std::collections::BTreeSet<&str> =
        extensions.iter().map(String::as_str).collect();
    group == extensions
}

/// Python `repr()` of one string: quote choice and escapes match the
/// CPython representation for the characters that occur here.
pub fn python_repr_str(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(text.len() + 2);
    out.push(quote);
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch == quote => {
                out.push('\\');
                out.push(ch);
            }
            ch if (ch as u32) < 0x20 || ch as u32 == 0x7f => {
                out.push_str(&format!("\\x{:02x}", ch as u32));
            }
            ch => out.push(ch),
        }
    }
    out.push(quote);
    out
}

/// Python `repr()` of a tuple of strings, including the one-item comma.
pub fn python_tuple_repr(items: &[String]) -> String {
    match items {
        [single] => format!("({},)", python_repr_str(single)),
        items => format!(
            "({})",
            items
                .iter()
                .map(|item| python_repr_str(item))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// Build `extension in ('jpg', 'png')` from free-form extension text.
///
/// Splits on commas, semicolons and whitespace, lowercases, drops a
/// leading dot and duplicate entries, then validates each extension.
pub fn extension_filter(text: &str) -> Result<String, String> {
    let mut extensions: Vec<String> = Vec::new();
    for part in text
        .trim()
        .split(|ch: char| ch == ',' || ch == ';' || ch.is_whitespace())
        .filter(|part| !part.is_empty())
    {
        let normalized = part.to_lowercase();
        let normalized = normalized.trim_start_matches('.').to_owned();
        if !extensions.contains(&normalized) {
            extensions.push(normalized);
        }
    }
    if extensions.is_empty() || extensions.iter().any(|item| !valid_extension(item)) {
        // Bilingual like the Python message: the editor shows one
        // string for both languages.
        return Err(
            "Enter extensions such as jpg, png, mp4 / Masukkan ekstensi seperti jpg, png, mp4"
                .to_owned(),
        );
    }
    Ok(format!("extension in {}", python_tuple_repr(&extensions)))
}

/// Parse one Python string literal and return it with the remaining text.
fn parse_python_string(input: &str) -> Option<(String, &str)> {
    let mut chars = input.char_indices();
    let (_, quote) = chars.next()?;
    if quote != '\'' && quote != '"' {
        return None;
    }
    let mut out = String::new();
    while let Some((index, ch)) = chars.next() {
        if ch == quote {
            return Some((out, &input[index + ch.len_utf8()..]));
        }
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        let (_, escape) = chars.next()?;
        match escape {
            '\\' => out.push('\\'),
            '\'' => out.push('\''),
            '"' => out.push('"'),
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            '0' => out.push('\0'),
            'x' | 'u' => {
                let count = if escape == 'x' { 2 } else { 4 };
                let hex: String = chars.by_ref().take(count).map(|(_, ch)| ch).collect();
                if hex.chars().count() != count || !hex.chars().all(|ch| ch.is_ascii_hexdigit()) {
                    return None;
                }
                let code = u32::from_str_radix(&hex, 16).ok()?;
                out.push(char::from_u32(code)?);
            }
            _ => return None,
        }
    }
    None
}

/// One token of the restricted Python expression grammar recognized here.
#[derive(Clone, Debug, PartialEq, Eq)]
enum FilterToken {
    Name(String),
    Str(String),
    Op(char),
}

/// Python's tokenizer whitespace outside brackets: space, tab, form feed.
/// Other Unicode spaces are not token separators in Python source.
fn is_python_whitespace(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\u{000c}')
}

/// Whether the remaining text is only whitespace, newlines and comments.
fn only_trivia(text: &str) -> bool {
    let mut rest = text;
    loop {
        rest = rest.trim_start_matches(|c: char| is_python_whitespace(c) || c == '\n' || c == '\r');
        if rest.is_empty() {
            return true;
        }
        let Some(after_hash) = rest.strip_prefix('#') else {
            return false;
        };
        match after_hash.find('\n') {
            Some(index) => rest = &after_hash[index..],
            None => return true,
        }
    }
}

/// Tokenize just enough Python to recognize the extension membership rule.
///
/// Newlines only separate tokens inside brackets (implicit line joining),
/// comments run to the end of the line, and a code line may not be indented,
/// like the real tokenizer.
fn tokenize_filter(text: &str) -> Option<Vec<FilterToken>> {
    let mut tokens = Vec::new();
    let mut depth = 0usize;
    let mut rest = text;
    let mut indent = 0usize;
    let mut line_start = true;
    let mut line_has_token = false;
    while let Some(c) = rest.chars().next() {
        if is_python_whitespace(c) {
            if depth == 0 && line_start {
                indent += 1;
            }
            rest = &rest[c.len_utf8()..];
            continue;
        }
        if c == '\n' || c == '\r' {
            rest = rest.trim_start_matches(['\r', '\n']);
            if depth > 0 {
                line_start = true;
                indent = 0;
                continue;
            }
            if line_has_token {
                // A logical newline ends the expression: only trivia may
                // follow.
                return only_trivia(rest).then_some(tokens);
            }
            // Blank or comment-only line.
            line_start = true;
            indent = 0;
            line_has_token = false;
            continue;
        }
        if c == '#' {
            match rest.find('\n') {
                Some(index) => rest = &rest[index..],
                None => return Some(tokens),
            }
            continue;
        }
        if depth == 0 && line_start && indent > 0 {
            // Python raises IndentationError for an indented expression.
            return None;
        }
        line_start = false;
        line_has_token = true;
        if matches!(c, '(' | '[' | '{') {
            depth += 1;
        } else if matches!(c, ')' | ']' | '}') {
            depth = depth.saturating_sub(1);
        }
        if matches!(c, '(' | ')' | '[' | ']' | '{' | '}' | ',') {
            tokens.push(FilterToken::Op(c));
            rest = &rest[c.len_utf8()..];
            continue;
        }
        if c == '\'' || c == '"' {
            let (value, tail) = parse_python_string(rest)?;
            tokens.push(FilterToken::Str(value));
            rest = tail;
            continue;
        }
        if c == '_' || c.is_alphabetic() {
            let end = rest
                .char_indices()
                .find(|(_, ch)| !(*ch == '_' || ch.is_alphanumeric()))
                .map_or(rest.len(), |(index, _)| index);
            tokens.push(FilterToken::Name(rest[..end].to_owned()));
            rest = &rest[end..];
            continue;
        }
        // Numbers, operators and anything else cannot appear in the rule.
        return None;
    }
    Some(tokens)
}

/// Drop parentheses that wrap the entire expression, like Python grouping.
fn strip_wrapping_parentheses(mut tokens: Vec<FilterToken>) -> Vec<FilterToken> {
    loop {
        if tokens.first() != Some(&FilterToken::Op('(')) {
            return tokens;
        }
        let mut depth = 0usize;
        let mut wraps = false;
        for (index, token) in tokens.iter().enumerate() {
            match token {
                FilterToken::Op('(') => depth += 1,
                FilterToken::Op(')') => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        wraps = index + 1 == tokens.len();
                        break;
                    }
                }
                _ => {}
            }
        }
        if !wraps {
            return tokens;
        }
        tokens = tokens[1..tokens.len() - 1].to_vec();
    }
}

/// One parsed literal element: a string or a nested tuple/list/set.
enum FilterElement {
    Str(String),
    Seq(Vec<FilterElement>),
}

struct FilterParser {
    tokens: Vec<FilterToken>,
    pos: usize,
}

impl FilterParser {
    fn peek(&self) -> Option<&FilterToken> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<FilterToken> {
        let token = self.tokens.get(self.pos).cloned();
        self.pos += usize::from(token.is_some());
        token
    }

    fn eat_op(&mut self, op: char) -> bool {
        if self.peek() == Some(&FilterToken::Op(op)) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect_op(&mut self, op: char) -> Option<()> {
        self.eat_op(op).then_some(())
    }

    /// `extension`, optionally grouped in parentheses.
    fn parse_atom(&mut self) -> Option<()> {
        if self.eat_op('(') {
            self.parse_atom()?;
            self.expect_op(')')
        } else {
            let FilterToken::Name(name) = self.next()? else {
                return None;
            };
            (name == "extension").then_some(())
        }
    }

    fn parse_element(&mut self) -> Option<FilterElement> {
        match self.next()? {
            FilterToken::Str(text) => Some(FilterElement::Str(text)),
            FilterToken::Op(open @ ('(' | '[' | '{')) => self.parse_sequence(open),
            _ => None,
        }
    }

    fn parse_sequence(&mut self, open: char) -> Option<FilterElement> {
        let close = match open {
            '(' => ')',
            '[' => ']',
            _ => '}',
        };
        let mut items = Vec::new();
        let mut saw_comma = false;
        if !self.eat_op(close) {
            loop {
                items.push(self.parse_element()?);
                if self.eat_op(',') {
                    saw_comma = true;
                    if self.eat_op(close) {
                        break;
                    }
                } else {
                    self.expect_op(close)?;
                    break;
                }
            }
        }
        if open == '(' && items.len() == 1 && !saw_comma {
            // Python `('jpg')` is the string itself, not a tuple.
            return items.pop();
        }
        Some(FilterElement::Seq(items))
    }

    /// `extension in <element>` with no chained comparison.
    fn parse_compare(&mut self) -> Option<FilterElement> {
        self.parse_atom()?;
        match self.next()? {
            FilterToken::Name(name) if name == "in" => {}
            _ => return None,
        }
        self.parse_element()
    }
}

/// Recognize only our simple extension membership rule.
///
/// Anything that is not exactly `extension in <tuple/list/set literal of
/// valid extensions>` returns `None`; arbitrary expressions are never
/// evaluated.
pub fn filter_extensions(value: &Value) -> Option<Vec<String>> {
    let Value::String(text) = value else {
        return None;
    };
    let tokens = strip_wrapping_parentheses(tokenize_filter(text)?);
    let mut parser = FilterParser { tokens, pos: 0 };
    let element = parser.parse_compare()?;
    if parser.pos != parser.tokens.len() {
        return None;
    }
    let FilterElement::Seq(items) = element else {
        return None;
    };
    let mut extensions = Vec::with_capacity(items.len());
    for item in items {
        let FilterElement::Str(text) = item else {
            return None;
        };
        extensions.push(text);
    }
    if extensions.is_empty() || extensions.iter().any(|item| !valid_extension(item)) {
        return None;
    }
    Some(extensions)
}

/// Combo-box entries `(data key, label)`; the advanced entry is only
/// present when the draft already holds an unrecognized filter.
pub fn choice_options(indonesian: bool, include_advanced: bool) -> Vec<(String, String)> {
    let mut options = vec![
        (
            "all".to_owned(),
            tr(
                indonesian,
                "All file types (disable the file filter for this website)",
                "Semua jenis file (matikan filter file untuk situs ini)",
            )
            .to_owned(),
        ),
        (
            "images".to_owned(),
            tr(
                indonesian,
                "Images only (including GIF)",
                "Hanya gambar (termasuk GIF)",
            )
            .to_owned(),
        ),
        (
            "videos".to_owned(),
            tr(indonesian, "Videos only", "Hanya video").to_owned(),
        ),
        (
            "audio".to_owned(),
            tr(indonesian, "Audio only", "Hanya audio").to_owned(),
        ),
        (
            "custom".to_owned(),
            tr(indonesian, "Choose extensions", "Pilih ekstensi").to_owned(),
        ),
    ];
    if include_advanced {
        options.push((
            "advanced".to_owned(),
            tr(
                indonesian,
                "Existing advanced filter (preserved)",
                "Filter lanjutan yang sudah ada (dipertahankan)",
            )
            .to_owned(),
        ));
    }
    options
}

/// Selected key for a draft value, mirroring the Python constructor.
pub fn choice_key(value: Option<&Value>, extensions: Option<&[String]>) -> String {
    if value.is_none() {
        return "all".to_owned();
    }
    if let Some(extensions) = extensions {
        if let Some((key, _)) = FILE_TYPES
            .iter()
            .find(|(_, items)| same_extension_set(items, extensions))
        {
            return (*key).to_owned();
        }
        return "custom".to_owned();
    }
    "advanced".to_owned()
}

/// Draft-source caption under the question.
pub fn source_text(explicit: bool, indonesian: bool) -> &'static str {
    if explicit {
        tr(
            indonesian,
            "Filter in the draft: customized for this website.",
            "Filter di draft: khusus situs ini.",
        )
    } else {
        tr(
            indonesian,
            "Filter in the draft: from shared settings or gallery-dl defaults.",
            "Filter di draft: dari pengaturan bersama atau bawaan gallery-dl.",
        )
    }
}

/// Help text for one selected key (Python `explain`).
pub fn explain_help(choice: &str, indonesian: bool) -> String {
    if choice == "advanced" {
        return tr(
            indonesian,
            "Your existing rule stays intact. Choose another file type to replace it, or edit file-filter in All settings.",
            "Aturan yang sudah ada tetap utuh. Pilih jenis lain untuk menggantinya, atau edit file-filter di Semua pengaturan.",
        )
        .to_owned();
    }
    let mut text = tr(
        indonesian,
        "Filters files by extension, after the website lists them. Does not reduce page requests or enable disabled videos. Existing post filters and website settings still apply. Use these file types updates the draft; save config to use it on future downloads.",
        "Menyaring ekstensi file setelah situs menampilkan daftar file. Tidak mengurangi permintaan halaman atau mengaktifkan video yang dimatikan. Filter postingan dan pengaturan situs tetap berlaku. Pakai jenis file ini mengubah draft; simpan config agar dipakai saat unduhan berikutnya.",
    )
    .to_owned();
    if let Some(items) = file_type_items(choice) {
        text.push('\n');
        text.push_str(&items.join(", "));
    }
    text
}

/// What the Apply button should do with the draft.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FilterDecision {
    /// Advanced rule: leave it untouched.
    Keep,
    /// Apply this extension expression (`None` disables the local filter).
    Set(Option<String>),
}

/// Widget state for one content-filter editor instance.
#[derive(Clone, Debug, PartialEq)]
pub struct ContentFilterView {
    pub indonesian: bool,
    pub explicit: bool,
    pub value: Option<Value>,
    pub advanced_available: bool,
    pub choice: String,
    pub extensions: String,
    pub help: String,
}

impl ContentFilterView {
    /// Python `ContentFilterEditor.__init__` up to `explain()`.
    pub fn new(value: Option<Value>, explicit: bool, indonesian: bool) -> Self {
        let extensions = value.as_ref().and_then(filter_extensions);
        let choice = choice_key(value.as_ref(), extensions.as_deref());
        let advanced_available = value.is_some() && extensions.is_none();
        let extensions_text = extensions.unwrap_or_default().join(", ");
        let help = explain_help(&choice, indonesian);
        Self {
            indonesian,
            explicit,
            value,
            advanced_available,
            choice,
            extensions: extensions_text,
            help,
        }
    }

    pub fn options(&self) -> Vec<(String, String)> {
        choice_options(self.indonesian, self.advanced_available)
    }

    pub fn choice_index(&self) -> i32 {
        self.options()
            .iter()
            .position(|(key, _)| key == &self.choice)
            .map_or(0, |index| index as i32)
    }

    /// The extensions field is only shown for the custom choice.
    pub fn extensions_visible(&self) -> bool {
        self.choice == "custom"
    }

    /// Apply is disabled while an advanced rule is preserved.
    pub fn apply_enabled(&self) -> bool {
        self.choice != "advanced"
    }

    /// Reset removes the local override and is only possible when the
    /// draft value was explicit.
    pub fn reset_enabled(&self) -> bool {
        self.explicit
    }

    /// Combo-box selection (index as delivered by the Slint combo).
    pub fn select_choice(&mut self, index: usize) {
        if let Some((key, _)) = self.options().get(index) {
            self.choice = key.clone();
        }
        self.help = explain_help(&self.choice, self.indonesian);
    }

    pub fn set_extensions(&mut self, text: &str) {
        self.extensions = text.to_owned();
        self.help = explain_help(&self.choice, self.indonesian);
    }

    /// Python `apply_filter`: on a parse error the help label shows the
    /// message and no decision is produced.
    pub fn apply(&mut self) -> Result<FilterDecision, String> {
        match self.choice.as_str() {
            "advanced" => Ok(FilterDecision::Keep),
            "all" => Ok(FilterDecision::Set(None)),
            key => {
                let text = if key == "custom" {
                    self.extensions.clone()
                } else {
                    file_type_items(key).unwrap_or_default().join(",")
                };
                match extension_filter(&text) {
                    Ok(expression) => Ok(FilterDecision::Set(Some(expression))),
                    Err(error) => {
                        self.help.clone_from(&error);
                        Err(error)
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Slint glue (opener functions for the Composer dialog)
// ---------------------------------------------------------------------------

use crate::app::{AppWindow, ContentFilterProps};
use slint::ComponentHandle;

/// Push one view-model into the `ContentFilterProps` global used by
/// `ui/editor_content_filter.slint`.
pub fn sync_content_filter(window: &AppWindow, view: &ContentFilterView) {
    let props = window.global::<ContentFilterProps>();
    props.set_indonesian(view.indonesian);
    let options = view.options();
    let labels: Vec<slint::SharedString> = options
        .iter()
        .map(|(_, label)| slint::SharedString::from(label.as_str()))
        .collect();
    props.set_choice_model(slint::ModelRc::new(slint::VecModel::from(labels)));
    props.set_choice_index(view.choice_index());
    props.set_source_text(source_text(view.explicit, view.indonesian).into());
    props.set_extensions_text(view.extensions.as_str().into());
    props.set_extensions_visible(view.extensions_visible());
    props.set_help_text(view.help.as_str().into());
    props.set_apply_enabled(view.apply_enabled());
    props.set_reset_enabled(view.reset_enabled());
}

/// Open (initialize and display) one content filter editor; returns the
/// view-model the host keeps for the callbacks.
pub fn open_content_filter_editor(
    window: &AppWindow,
    value: Option<Value>,
    explicit: bool,
    indonesian: bool,
) -> ContentFilterView {
    let view = ContentFilterView::new(value, explicit, indonesian);
    sync_content_filter(window, &view);
    view
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn extension_filter_normalizes_dedupes_and_validates() {
        assert_eq!(
            extension_filter("JPG, .png; jpg  mp4").expect("valid extensions"),
            "extension in ('jpg', 'png', 'mp4')"
        );
        assert_eq!(
            extension_filter("jpg").expect("single extension"),
            "extension in ('jpg',)"
        );
        for invalid in ["", "   ", "jpg, toolongextension", "jp g?", "jpg,png,,,"] {
            if invalid == "jpg,png,,," {
                continue;
            }
            assert!(extension_filter(invalid).is_err(), "{invalid:?}");
        }
        // Empty separators alone are dropped, so this one is valid.
        assert_eq!(
            extension_filter("jpg,png,,,").expect("separators are dropped"),
            "extension in ('jpg', 'png')"
        );
    }

    #[test]
    fn filter_extensions_only_recognizes_the_membership_rule() {
        for accepted in [
            "extension in ('jpg', 'png')",
            "extension in ['mp4']",
            "extension in ('jpg',)",
            "(extension in ('jpg',))",
            "((extension in ('jpg',)))",
            "(extension) in ('jpg',)",
            "extension in (('jpg',))",
            "extension in {'jpg'}",
            "extension in ('jpg', 'png',)",
            "extension in\t('jpg',)",
            "extension in ('jpg',) # trailing comment",
            "extension in ('jpg',) # )",
            "extension in (\n 'jpg',\n)",
            "extension in ((('jpg',)))",
            "extension in ('jpg', 'jpg')",
            "extension in ('jp\\x67',)",
        ] {
            assert!(
                filter_extensions(&json!(accepted)).is_some(),
                "{accepted:?}"
            );
        }
        assert_eq!(
            filter_extensions(&json!("extension in ('jpg', 'png')")),
            Some(vec!["jpg".to_owned(), "png".to_owned()])
        );
        assert_eq!(
            filter_extensions(&json!("extension in ['mp4']")),
            Some(vec!["mp4".to_owned()])
        );
        assert_eq!(
            filter_extensions(&json!("extension in ('jpg',)")),
            Some(vec!["jpg".to_owned()])
        );
        for rejected in [
            json!("extension in ('jpg')"),         // a plain string, not a tuple
            json!("extension == 'jpg'"),           // not an `in` comparison
            json!("extension in ('jpg') or True"), // trailing expression
            json!("extension in ()"),              // empty
            json!("extension in ('bad ext',)"),    // invalid extension
            json!("extension in (1, 2)"),          // not strings
            json!("__import__('os').system('x')"), // arbitrary code
            json!("extension in ('jpg') == x"),    // chained comparison
            json!("extensionin ('jpg',)"),         // identifier has no token boundary
            json!("extension\u{a0}in ('jpg',)"),   // not Python whitespace
            json!("extension\u{b}in ('jpg',)"),    // not Python whitespace
            json!("extension in ('jpg',)\nin ('png',)"), // second statement
            json!("extension in [('jpg',)]"),      // list of a tuple, not strings
            json!("extension in ('jpg',) in ('png',)"),
            json!("extension in {'a': 1}"),      // dict, not a set
            json!("extension in ('jpg'\n)"),     // a plain string via grouping
            json!("(extension in ('jpg',) # )"), // the comment hides the close
            json!(5),
        ] {
            assert_eq!(filter_extensions(&rejected), None, "{rejected}");
        }
    }

    #[test]
    fn filter_extensions_tokenizes_like_python() {
        // Indentation is an error for a code line, but blank and comment
        // lines before the expression are fine.
        assert_eq!(filter_extensions(&json!(" extension in ('jpg',)")), None);
        assert_eq!(filter_extensions(&json!("\n extension in ('jpg',)")), None);
        assert!(filter_extensions(&json!("\nextension in ('jpg',)")).is_some());
        assert!(filter_extensions(&json!("  # comment\nextension in ('jpg',)")).is_some());
        // Newlines are joined inside brackets.
        assert!(filter_extensions(&json!("extension in (\n 'jpg',\n)")).is_some());
        assert_eq!(filter_extensions(&json!("extension in\\ ('jpg',)")), None);
        assert_eq!(filter_extensions(&json!("extension in ('jpg',)\n x")), None);
    }

    #[test]
    fn extension_groups_and_python_repr_are_stable() {
        assert_eq!(file_type_items("videos"), Some(FILE_TYPES[1].1));
        assert_eq!(file_type_items("nope"), None);
        assert_eq!(python_repr_str("plain"), "'plain'");
        assert_eq!(python_repr_str("it's"), "\"it's\"");
        assert_eq!(python_repr_str("both ' and \""), "'both \\' and \"'");
        assert_eq!(python_repr_str("a\nb\tc\\d"), "'a\\nb\\tc\\\\d'");
        assert_eq!(python_tuple_repr(&[]), "()");
        assert_eq!(python_tuple_repr(&["a".to_owned()]), "('a',)");
        assert_eq!(
            python_tuple_repr(&["a".to_owned(), "b".to_owned()]),
            "('a', 'b')"
        );
    }

    #[test]
    fn choice_key_matches_python_selection() {
        let images: Vec<String> = FILE_TYPES[0]
            .1
            .iter()
            .map(|item| (*item).to_owned())
            .collect();
        assert_eq!(choice_key(None, None), "all");
        assert_eq!(choice_key(Some(&json!("x")), Some(&images)), "images");
        assert_eq!(
            choice_key(Some(&json!("x")), Some(&["jpg".to_owned()])),
            "custom"
        );
        assert_eq!(choice_key(Some(&json!("x")), Some(&[])), "custom");
        assert_eq!(choice_key(Some(&json!("x")), None), "advanced");
        // A non-string non-null value has no recognized extensions.
        assert_eq!(choice_key(Some(&json!(["a"])), None), "advanced");
    }

    #[test]
    fn options_and_help_follow_the_selected_key() {
        let options = choice_options(false, false);
        assert_eq!(
            options
                .iter()
                .map(|(key, _)| key.as_str())
                .collect::<Vec<_>>(),
            ["all", "images", "videos", "audio", "custom"]
        );
        assert_eq!(choice_options(false, true).len(), 6);
        assert!(
            explain_help("images", false)
                .ends_with("jpg, jpeg, png, gif, webp, avif, bmp, tif, tiff, heic, heif")
        );
        assert!(explain_help("advanced", false).starts_with("Your existing rule stays intact"));
        assert!(explain_help("advanced", true).starts_with("Aturan yang sudah ada tetap utuh"));
        assert!(!explain_help("custom", false).contains('\n'));
        assert_eq!(
            source_text(true, false),
            "Filter in the draft: customized for this website."
        );
        assert_eq!(
            source_text(false, true),
            "Filter di draft: dari pengaturan bersama atau bawaan gallery-dl."
        );
    }

    #[test]
    fn apply_returns_the_draft_decision() {
        let mut view = ContentFilterView::new(None, false, false);
        assert_eq!(view.apply(), Ok(FilterDecision::Set(None)));

        view.select_choice(1); // images
        assert_eq!(
            view.apply(),
            Ok(FilterDecision::Set(Some(
                "extension in ('jpg', 'jpeg', 'png', 'gif', 'webp', 'avif', 'bmp', 'tif', 'tiff', 'heic', 'heif')"
                    .to_owned()
            )))
        );

        view.select_choice(4); // custom
        view.set_extensions("mp4, webm");
        assert!(view.extensions_visible());
        assert_eq!(
            view.apply(),
            Ok(FilterDecision::Set(Some(
                "extension in ('mp4', 'webm')".to_owned()
            )))
        );

        view.set_extensions("not an ext!");
        let error = view.apply().expect_err("invalid custom extensions");
        assert_eq!(view.help, error);

        let mut advanced = ContentFilterView::new(Some(json!("custom_rule")), true, false);
        assert_eq!(advanced.choice, "advanced");
        assert!(!advanced.apply_enabled());
        assert!(advanced.reset_enabled());
        assert_eq!(advanced.apply(), Ok(FilterDecision::Keep));
    }

    #[test]
    fn view_selection_round_trips_through_the_combo() {
        let images: Vec<String> = FILE_TYPES[0]
            .1
            .iter()
            .map(|item| (*item).to_owned())
            .collect();
        let expression = format!("extension in {}", python_tuple_repr(&images));
        let mut view = ContentFilterView::new(Some(json!(expression)), true, true);
        assert_eq!(view.choice, "images");
        assert_eq!(view.extensions, images.join(", "));
        assert_eq!(view.choice_index(), 1);
        view.select_choice(0);
        assert_eq!(view.choice, "all");
        assert!(!view.extensions_visible());
        view.select_choice(4);
        assert!(view.extensions_visible());
        assert_eq!(view.choice_index(), 4);
    }
}
