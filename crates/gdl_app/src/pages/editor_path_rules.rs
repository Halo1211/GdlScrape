//! Ordered folder / file-name rules editor view-model.
//!
//! Port of `gallery_dl_app/path_rules_editor.py` (`PathRulesEditor`,
//! `rule_condition`, `read_rule_condition`): edit ordered folder and
//! filename rules without typing expressions or JSON.  Conditions are
//! parsed textually and never executed.
//!
//! The Slint component lives in `ui/editor_path_rules.slint`
//! (`PathRulesEditor` plus the `PathRulesProps` global).
//!
//! Snapshot dictionaries returned by [`PathRulesState::snapshot_value`]
//! keep the Python field names (`path_rule_form`, `rules`, `row`,
//! `base_value`, `base_remove`, `condition`, `argument`,
//! `condition_changed`, `destination`, `kind`) so the composer can save
//! and restore an in-progress rule edit exactly like the Python app.

// Consumed by the Composer Site Config Studio host
// (`pages::composer::init_*_editor` + callback registration).

use serde_json::{Map, Value, json};

use super::editor_content_filter::{
    FILE_TYPES, extension_filter, filter_extensions, python_repr_str, python_tuple_repr,
};

fn tr(indonesian: bool, english: &str, indonesian_text: &str) -> String {
    if indonesian {
        indonesian_text.to_owned()
    } else {
        english.to_owned()
    }
}

/// Build a condition expression from the form fields.
pub fn rule_condition(kind: &str, text: &str) -> Result<String, String> {
    if kind == "otherwise" {
        return Ok(String::new());
    }
    if let Some(items) = FILE_TYPES
        .iter()
        .find(|(key, _)| *key == kind)
        .map(|(_, items)| *items)
    {
        return extension_filter(&items.join(","));
    }
    if kind == "extension" {
        return extension_filter(text);
    }
    if text.trim().is_empty() {
        return Err("Fill the condition value / Isi nilai kondisi".to_owned());
    }
    if kind == "subcategory" {
        return Ok(format!("subcategory == {}", python_repr_str(text.trim())));
    }
    if matches!(kind, "title" | "content" | "description") {
        // Missing website fields simply do not match; nothing runs here.
        return Ok(format!(
            "{} in str(locals().get('{}') or '')",
            python_repr_str(text),
            kind
        ));
    }
    Err("Keep the advanced condition or choose a supported condition".to_owned())
}

fn normalize_ws(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join("")
}

/// Parse one Python string literal, returning it with the remainder.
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

/// `name == 'literal'` with nothing after the literal.
fn parse_eq_rule(expression: &str, name: &str) -> Option<String> {
    let rest = expression.trim().strip_prefix(name)?.trim_start();
    let rest = rest.strip_prefix("==")?;
    let (text, remainder) = parse_python_string(rest.trim_start())?;
    remainder.trim().is_empty().then_some(text)
}

/// `'literal' in title` or `'literal' in str(locals().get('title') or '')`.
fn parse_in_rule(expression: &str) -> Option<(String, String)> {
    let (text, rest) = parse_python_string(expression.trim())?;
    let rest = rest.trim_start().strip_prefix("in")?;
    let right = rest.trim();
    for field in ["title", "content", "description"] {
        if right == field {
            return Some((field.to_owned(), text));
        }
        let expected = format!("str(locals().get('{field}') or '')");
        if normalize_ws(right) == normalize_ws(&expected) {
            return Some((field.to_owned(), text));
        }
    }
    None
}

/// Recognize a rule condition, returning `(kind, argument)`.
///
/// Unrecognized expressions become `advanced` with an empty argument and
/// are preserved verbatim.
pub fn read_rule_condition(expression: &str) -> (String, String) {
    if expression.is_empty() {
        return ("otherwise".to_owned(), String::new());
    }
    if let Some(extensions) = filter_extensions(&Value::String(expression.to_owned())) {
        let key = FILE_TYPES
            .iter()
            .find(|(_, items)| {
                let group: std::collections::BTreeSet<&str> = items.iter().copied().collect();
                let found: std::collections::BTreeSet<&str> =
                    extensions.iter().map(String::as_str).collect();
                group == found
            })
            .map_or("extension", |(key, _)| *key);
        return (key.to_owned(), extensions.join(", "));
    }
    if let Some(text) = parse_eq_rule(expression, "subcategory") {
        return ("subcategory".to_owned(), text);
    }
    if let Some(text) = parse_eq_rule(expression, "extension")
        && filter_extensions(&Value::String(format!(
            "extension in {}",
            python_tuple_repr(std::slice::from_ref(&text))
        )))
        .is_some()
    {
        return ("extension".to_owned(), text);
    }
    if let Some((field, text)) = parse_in_rule(expression) {
        return (field, text);
    }
    ("advanced".to_owned(), String::new())
}

/// Condition combo entries `(key, label)` in Python order.
pub fn condition_options(indonesian: bool, kind: &str) -> Vec<(String, String)> {
    let mut options = vec![
        (
            "otherwise".to_owned(),
            tr(indonesian, "Otherwise", "Selain itu"),
        ),
        (
            "title".to_owned(),
            tr(indonesian, "Title contains", "Judul mengandung"),
        ),
        (
            "content".to_owned(),
            tr(
                indonesian,
                "Post text contains",
                "Teks postingan mengandung",
            ),
        ),
        (
            "description".to_owned(),
            tr(indonesian, "Description contains", "Deskripsi mengandung"),
        ),
        (
            "subcategory".to_owned(),
            tr(indonesian, "Page type is", "Jenis halaman adalah"),
        ),
    ];
    if kind == "filename" {
        for (key, en, id_text) in [
            ("images", "Image file", "File gambar"),
            ("videos", "Video file", "File video"),
            ("audio", "Audio file", "File audio"),
            (
                "extension",
                "File extension is one of",
                "Ekstensi file termasuk",
            ),
        ] {
            options.push((key.to_owned(), tr(indonesian, en, id_text)));
        }
    }
    options.push((
        "advanced".to_owned(),
        tr(
            indonesian,
            "Existing advanced condition (preserved)",
            "Kondisi lanjutan yang sudah ada (dipertahankan)",
        ),
    ));
    options
}

/// Rules list built from a draft value: object pairs, one anonymous rule
/// for a non-object value, or no rules for null.
pub fn rules_from_value(value: &Value) -> Vec<(String, Value)> {
    match value {
        Value::Object(map) => map
            .iter()
            .map(|(key, item)| (key.clone(), item.clone()))
            .collect(),
        Value::Null => Vec::new(),
        other => vec![(String::new(), other.clone())],
    }
}

/// Object form of an ordered rule list (duplicate conditions collapse,
/// exactly like Python `dict(rules)`).
pub fn rules_to_value(rules: &[(String, Value)]) -> Value {
    let mut map = Map::new();
    for (condition, value) in rules {
        map.insert(condition.clone(), value.clone());
    }
    Value::Object(map)
}

fn value_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => super::editor_config_value::python_str(other),
    }
}

/// Destination summary for the rules list (` / ` for directory levels).
pub fn destination_summary(value: &Value) -> String {
    if let Value::Array(parts) = value
        && parts.iter().all(Value::is_string)
    {
        return parts
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" / ");
    }
    value_text(value)
}

fn destination_text(kind: &str, value: &Value) -> String {
    if kind == "directory"
        && let Value::Array(parts) = value
        && parts.iter().all(Value::is_string)
    {
        return parts
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("\n");
    }
    value_text(value)
}

/// A change request for the host (`change(value, remove)` in Python).
#[derive(Clone, Debug, PartialEq)]
pub struct RuleChange {
    pub payload: Value,
    pub remove: bool,
}

/// State of one path-rules editor instance.
#[derive(Clone, Debug)]
pub struct PathRulesState {
    pub kind: String,
    pub site: String,
    pub indonesian: bool,
    /// Whether the draft value came from an explicit site setting.
    pub explicit: bool,
    pub rules: Vec<(String, Value)>,
    pub valid: bool,
    pub active_row: i32,
    pub current_row: i32,
    pub form_dirty: bool,
    pub condition_changed: bool,
    pub base_value: Value,
    pub base_remove: bool,
    pub condition: String,
    pub argument: String,
    pub argument_choices: Vec<String>,
    pub argument_visible: bool,
    pub argument_placeholder: String,
    pub destination: String,
    pub preview: String,
    pub preview_error: bool,
    pub update_enabled: bool,
    pub row_titles: Vec<String>,
    pub loading: bool,
}

impl PathRulesState {
    /// Python constructor: keep the incoming value as the base draft and
    /// start editing row 0.
    pub fn new(
        kind: &str,
        value: Option<&Value>,
        explicit: bool,
        site: &str,
        indonesian: bool,
    ) -> Self {
        let base_value = value.cloned().unwrap_or(Value::Null);
        let mut state = Self {
            kind: kind.to_owned(),
            site: site.to_owned(),
            indonesian,
            explicit,
            rules: rules_from_value(&base_value),
            valid: true,
            active_row: -1,
            current_row: -1,
            form_dirty: false,
            condition_changed: false,
            base_value,
            base_remove: !explicit,
            condition: "otherwise".to_owned(),
            argument: String::new(),
            argument_choices: Vec::new(),
            argument_visible: false,
            argument_placeholder: String::new(),
            destination: String::new(),
            preview: String::new(),
            preview_error: false,
            update_enabled: false,
            row_titles: Vec::new(),
            loading: false,
        };
        state.reload(0);
        state
    }

    pub fn condition_options(&self) -> Vec<(String, String)> {
        condition_options(self.indonesian, &self.kind)
    }

    /// Combo entry for the current condition (advanced fallback).
    pub fn condition_index(&self) -> i32 {
        self.condition_options()
            .iter()
            .position(|(key, _)| key == &self.condition)
            .map_or(0, |index| index as i32)
    }

    fn condition_label(&self, kind: &str) -> Option<String> {
        self.condition_options()
            .into_iter()
            .find(|(key, _)| key == kind)
            .map(|(_, label)| label)
    }

    /// Rules-list caption for one condition expression.
    pub fn title(&self, expression: &str) -> String {
        let (kind, argument) = read_rule_condition(expression);
        let Some(label) = self.condition_label(&kind) else {
            return tr(
                self.indonesian,
                "Advanced condition (preserved)",
                "Kondisi lanjutan (dipertahankan)",
            );
        };
        if kind == "advanced" {
            return tr(
                self.indonesian,
                "Advanced condition (preserved)",
                "Kondisi lanjutan (dipertahankan)",
            );
        }
        let is_file_type = FILE_TYPES.iter().any(|(key, _)| *key == kind);
        if argument.is_empty() || is_file_type {
            label
        } else {
            format!("{label}: {argument}")
        }
    }

    fn list_row_text(&self, condition: &str, value: &Value) -> String {
        let text = destination_summary(value);
        format!(
            "{} → {}",
            self.title(condition),
            if text.is_empty() {
                tr(self.indonesian, "Base folder", "Folder utama")
            } else {
                text
            }
        )
    }

    /// Rebuild the rules list and select one row (`reload`).
    pub fn reload(&mut self, selected: i32) {
        self.loading = true;
        self.row_titles = self
            .rules
            .iter()
            .map(|(condition, value)| self.list_row_text(condition, value))
            .collect();
        self.loading = false;
        let last = self.rules.len() as i32 - 1;
        self.current_row = if self.rules.is_empty() {
            -1
        } else {
            selected.min(last)
        };
        let _ = self.select_rule();
    }

    /// Selection handler; returns a change request when a dirty form is
    /// published first.
    pub fn select_rule(&mut self) -> Option<RuleChange> {
        if self.loading {
            return None;
        }
        if self.form_dirty {
            match self.parse_snapshot_value(&self.snapshot_value()) {
                Ok(rules) => {
                    self.rules = rules.into_iter().collect();
                    self.form_dirty = false;
                    self.base_value = rules_to_value(&self.rules);
                    self.base_remove = false;
                    let change = RuleChange {
                        payload: self.base_value.clone(),
                        remove: false,
                    };
                    self.reload(self.current_row);
                    return Some(change);
                }
                Err(error) => {
                    self.current_row = self.active_row;
                    self.preview = error;
                    self.preview_error = true;
                    return None;
                }
            }
        }
        let row = self.current_row;
        self.active_row = row;
        self.loading = true;
        let (expression, value) = self
            .rules
            .get(row.max(0) as usize)
            .filter(|_| row >= 0)
            .cloned()
            .unwrap_or_else(|| {
                (
                    String::new(),
                    if self.kind == "directory" {
                        Value::Array(Vec::new())
                    } else {
                        Value::String(String::new())
                    },
                )
            });
        let (kind, argument) = read_rule_condition(&expression);
        let available = self.condition_options();
        self.condition = if available.iter().any(|(key, _)| *key == kind) {
            kind.clone()
        } else {
            "advanced".to_owned()
        };
        self.argument_choices = if kind == "subcategory" {
            gdl_config::installed_page_types(&self.site)
        } else {
            Vec::new()
        };
        self.argument = argument;
        self.destination = destination_text(&self.kind, &value);
        self.loading = false;
        self.condition_changed = false;
        self.show_preview();
        None
    }

    /// Refresh preview/visibility (`show_preview`).
    pub fn show_preview(&mut self) {
        if self.loading {
            return;
        }
        let kind = self.condition.clone();
        self.argument_visible = matches!(
            kind.as_str(),
            "title" | "content" | "description" | "subcategory" | "extension"
        );
        self.argument_placeholder = if kind == "extension" {
            "jpg, png, mp4".to_owned()
        } else if kind == "subcategory" {
            "favorite".to_owned()
        } else {
            tr(
                self.indonesian,
                "Word or phrase, e.g. nature",
                "Kata atau frasa, misalnya nature",
            )
        };
        self.update_enabled = self.valid
            && (kind != "advanced" || (self.current_row >= 0 && !self.condition_changed));
        let patterns: Vec<String> = if self.kind == "directory" {
            self.destination.lines().map(str::to_owned).collect()
        } else {
            vec![self.destination.clone()]
        };
        if self.kind == "filename" && self.destination.is_empty() {
            self.preview = tr(
                self.indonesian,
                "Enter a pattern, or leave this form to keep the website's existing defaults.",
                "Masukkan pola, atau biarkan formulir ini untuk memakai bawaan situs yang sudah ada.",
            );
            self.preview_error = false;
            return;
        }
        let mut parts = Vec::new();
        for pattern in &patterns {
            match gdl_config::filename_example(pattern, &self.site) {
                Ok(text) => parts.push(text),
                Err(_) => {
                    self.preview = tr(
                        self.indonesian,
                        "Advanced pattern preserved; actual results need this website's metadata.",
                        "Pola lanjutan dipertahankan; hasil nyata mengikuti metadata situs ini.",
                    );
                    self.preview_error = true;
                    return;
                }
            }
        }
        let text = if parts.is_empty() {
            tr(self.indonesian, "Base folder", "Folder utama")
        } else {
            parts.join(" / ")
        };
        self.preview = format!(
            "{}{text}",
            tr(
                self.indonesian,
                "Example result when this rule matches (sample data): ",
                "Contoh hasil ketika aturan cocok (data ilustrasi): ",
            )
        );
        self.preview_error = false;
    }

    /// Condition combo changed (`change_condition`).
    pub fn change_condition(&mut self) -> Option<RuleChange> {
        if self.loading {
            return None;
        }
        self.condition_changed = true;
        if self.condition == "subcategory" {
            self.argument_choices = gdl_config::installed_page_types(&self.site);
        }
        self.show_preview();
        Some(self.publish_form())
    }

    /// Argument edited (`change_argument`).
    pub fn change_argument(&mut self) -> Option<RuleChange> {
        if self.loading {
            return None;
        }
        self.condition_changed = true;
        self.show_preview();
        Some(self.publish_form())
    }

    /// Destination edited (`edit_destination`).
    pub fn edit_destination(&mut self) -> Option<RuleChange> {
        if self.loading {
            return None;
        }
        self.show_preview();
        Some(self.publish_form())
    }

    /// Publish the in-progress form (`publish_form`).
    pub fn publish_form(&mut self) -> RuleChange {
        self.form_dirty = true;
        RuleChange {
            payload: self.snapshot_value(),
            remove: false,
        }
    }

    /// Python `snapshot()` as a JSON object.
    pub fn snapshot_value(&self) -> Value {
        let rules: Vec<Value> = self
            .rules
            .iter()
            .map(|(condition, value)| json!([condition, value]))
            .collect();
        let destination = if self.kind == "directory" {
            Value::Array(
                self.destination
                    .lines()
                    .map(|line| Value::String(line.to_owned()))
                    .collect(),
            )
        } else {
            Value::String(self.destination.clone())
        };
        json!({
            "path_rule_form": true,
            "rules": rules,
            "row": self.active_row,
            "base_value": self.base_value,
            "base_remove": self.base_remove,
            "condition": self.condition,
            "argument": self.argument,
            "condition_changed": self.condition_changed,
            "destination": destination,
            "kind": self.kind,
        })
    }

    /// Python `parse_snapshot`: validate the form and merge it into the
    /// ordered rule map.
    pub fn parse_snapshot_value(&self, snapshot: &Value) -> Result<Map<String, Value>, String> {
        let mut rules: Vec<(String, Value)> = snapshot
            .get("rules")
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .filter_map(|row| {
                        let pair = row.as_array()?;
                        Some((
                            pair.first()?.as_str()?.to_owned(),
                            pair.get(1).cloned().unwrap_or(Value::Null),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let row = snapshot.get("row").and_then(Value::as_i64).unwrap_or(-1) as i32;
        let condition_changed = snapshot
            .get("condition_changed")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let expression = if row >= 0 && !condition_changed {
            rules
                .get(row as usize)
                .map(|(condition, _)| condition.clone())
                .unwrap_or_else(|| {
                    rule_condition(
                        snapshot
                            .get("condition")
                            .and_then(Value::as_str)
                            .unwrap_or(""),
                        snapshot
                            .get("argument")
                            .and_then(Value::as_str)
                            .unwrap_or(""),
                    )
                    .unwrap_or_default()
                })
        } else {
            rule_condition(
                snapshot
                    .get("condition")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
                snapshot
                    .get("argument")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
            )?
        };
        if rules
            .iter()
            .enumerate()
            .any(|(index, (condition, _))| condition == &expression && index as i32 != row)
        {
            return Err(
                "This condition already has a rule; only one Otherwise rule is allowed / Kondisi sudah punya aturan; hanya satu Selain itu yang diizinkan"
                    .to_owned(),
            );
        }
        let value = snapshot
            .get("destination")
            .cloned()
            .unwrap_or(Value::String(String::new()));
        let kind = snapshot
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or(&self.kind)
            .to_owned();
        if kind == "filename" && value.as_str().is_none_or(|text| text.trim().is_empty()) {
            return Err("Enter a file name pattern / Masukkan pola nama file".to_owned());
        }
        if row >= 0 {
            if let Some(slot) = rules.get_mut(row as usize) {
                *slot = (expression, value);
            } else {
                rules.push((expression, value));
            }
        } else {
            rules.push((expression, value));
        }
        Self::validate_rules(&rules, &kind)?;
        Ok(rules.into_iter().collect())
    }

    /// Restore an in-progress form (`restore_snapshot`).
    pub fn restore_snapshot(&mut self, snapshot: &Value) {
        self.loading = true;
        self.base_value = snapshot.get("base_value").cloned().unwrap_or(Value::Null);
        self.base_remove = snapshot
            .get("base_remove")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        self.active_row = snapshot.get("row").and_then(Value::as_i64).unwrap_or(0) as i32;
        self.current_row = self.active_row;
        self.condition = snapshot
            .get("condition")
            .and_then(Value::as_str)
            .unwrap_or("otherwise")
            .to_owned();
        self.argument_choices = if self.condition == "subcategory" {
            gdl_config::installed_page_types(&self.site)
        } else {
            Vec::new()
        };
        self.argument = snapshot
            .get("argument")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        self.destination = match snapshot.get("destination") {
            Some(Value::Array(lines)) => lines
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join("\n"),
            Some(Value::String(text)) => text.clone(),
            _ => String::new(),
        };
        self.condition_changed = snapshot
            .get("condition_changed")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        self.loading = false;
        self.form_dirty = true;
        self.show_preview();
    }

    /// Start a new rule (`new_rule`).
    pub fn new_rule(&mut self) -> Option<RuleChange> {
        self.current_row = -1;
        let _ = self.select_rule();
        if self.current_row != -1 {
            return None;
        }
        self.loading = true;
        self.active_row = -1;
        self.condition = "title".to_owned();
        self.argument.clear();
        self.destination.clear();
        self.loading = false;
        self.condition_changed = true;
        self.show_preview();
        let change = self.publish_form();
        self.preview = tr(
            self.indonesian,
            "Fill the condition and destination, then Update rule in draft.",
            "Isi kondisi dan tujuan, lalu Perbarui aturan di draft.",
        );
        Some(change)
    }

    /// Apply the form (`update_rule`).
    pub fn update_rule(&mut self) -> Option<RuleChange> {
        let row = self.active_row;
        match self.parse_snapshot_value(&self.snapshot_value()) {
            Ok(rules) => {
                self.rules = rules.into_iter().collect();
                let row = if row < 0 {
                    self.rules.len() as i32 - 1
                } else {
                    row
                };
                self.form_dirty = false;
                match self.commit(row) {
                    Ok(change) => change,
                    Err(error) => {
                        self.preview = error;
                        self.preview_error = true;
                        None
                    }
                }
            }
            Err(error) => {
                self.preview = error;
                self.preview_error = true;
                None
            }
        }
    }

    /// Drop the in-progress edit (`discard_edit`).
    pub fn discard_edit(&mut self) -> RuleChange {
        self.form_dirty = false;
        self.rules = rules_from_value(&self.base_value);
        self.reload(self.active_row.max(0));
        RuleChange {
            payload: self.base_value.clone(),
            remove: self.base_remove,
        }
    }

    /// Publish the current rule list and reload (`commit`).
    pub fn commit(&mut self, selected: i32) -> Result<Option<RuleChange>, String> {
        Self::validate_rules(&self.rules, &self.kind)?;
        self.form_dirty = false;
        self.base_value = rules_to_value(&self.rules);
        self.base_remove = false;
        self.reload(selected);
        Ok(Some(RuleChange {
            payload: self.base_value.clone(),
            remove: false,
        }))
    }

    /// Validate saved rules (`validate_rules`).
    pub fn validate_rules(rules: &[(String, Value)], kind: &str) -> Result<(), String> {
        let invalid = rules.iter().any(|(_, value)| {
            if kind == "directory" {
                !matches!(value, Value::Array(parts) if parts.iter().all(Value::is_string))
            } else {
                !value.is_string()
            }
        });
        if invalid {
            return Err(
                "A saved rule has an invalid value. Use All settings or Fill an example / Nilai aturan tidak valid. Gunakan Semua pengaturan atau Isi contoh"
                    .to_owned(),
            );
        }
        Ok(())
    }

    /// Move the selected rule (`move`).
    pub fn move_rule(&mut self, direction: i32) -> Option<RuleChange> {
        if self.form_dirty {
            let _ = self.update_rule();
            if self.form_dirty {
                return None;
            }
        }
        let row = self.current_row;
        let target = row + direction;
        if row >= 0 && target >= 0 && (target as usize) < self.rules.len() {
            self.rules.swap(row as usize, target as usize);
            return self.commit(target).ok().flatten();
        }
        None
    }

    /// Remove the selected rule (`remove_rule`).
    pub fn remove_rule(&mut self) -> Option<RuleChange> {
        let row = self.current_row;
        if row >= 0 && (row as usize) < self.rules.len() {
            self.rules.remove(row as usize);
            self.form_dirty = false;
            return self.commit((row - 1).max(0)).ok().flatten();
        }
        None
    }

    /// Replace the rules with the Python example (`fill_example`).
    pub fn fill_example(&mut self) -> Option<RuleChange> {
        if self.kind == "directory" {
            self.rules = vec![
                (
                    rule_condition("title", "nature").unwrap_or_default(),
                    json!([self.site, "Nature"]),
                ),
                (String::new(), json!([self.site, "Other"])),
            ];
        } else {
            self.rules = vec![
                (
                    rule_condition("images", "").unwrap_or_default(),
                    json!("{id|filename}_image.{extension}"),
                ),
                (
                    rule_condition("videos", "").unwrap_or_default(),
                    json!("{id|filename}_video.{extension}"),
                ),
                (String::new(), json!("{id|filename}.{extension}")),
            ];
        }
        self.valid = true;
        self.commit(0).ok().flatten()
    }
}

// ---------------------------------------------------------------------------
// Slint glue (opener functions for the Composer dialog)
// ---------------------------------------------------------------------------

use crate::app::{AppWindow, PathRulesProps};
use slint::ComponentHandle;

impl PathRulesState {
    pub fn up_enabled(&self) -> bool {
        self.current_row > 0
    }

    pub fn down_enabled(&self) -> bool {
        self.current_row >= 0 && self.current_row < self.rules.len() as i32 - 1
    }

    pub fn remove_enabled(&self) -> bool {
        self.current_row >= 0
    }
}

/// Push one rules editor state into `PathRulesProps`
/// (`ui/editor_path_rules.slint`).
pub fn sync_path_rules(window: &AppWindow, state: &PathRulesState) {
    let props = window.global::<PathRulesProps>();
    let indonesian = state.indonesian;
    props.set_indonesian(indonesian);
    props.set_title_text(
        if state.kind == "directory" {
            tr(indonesian, "Folder rules", "Aturan folder")
        } else {
            tr(indonesian, "File name rules", "Aturan nama file")
        }
        .into(),
    );
    props.set_note_text(
        tr(
            indonesian,
            "Rules are checked from top to bottom. The first match wins; Otherwise is the fallback. Edit a rule, then Update rule in draft. Save config to use it on future downloads.",
            "Aturan diperiksa dari atas ke bawah. Yang pertama cocok dipakai; Selain itu adalah pilihan cadangan. Edit aturan lalu Perbarui aturan di draft. Simpan config untuk unduhan berikutnya.",
        )
        .into(),
    );
    props.set_source_text(
        if state.explicit {
            tr(
                indonesian,
                "Editing rules for this website's draft.",
                "Mengedit aturan pada draft situs ini.",
            )
        } else {
            tr(
                indonesian,
                "Uses shared rules if saved there; otherwise uses this website's own defaults. Updating a rule creates a website override.",
                "Memakai aturan bersama bila ada; jika tidak, memakai bawaan situs ini. Memperbarui aturan membuat pengaturan khusus situs.",
            )
        }
        .into(),
    );
    let rows: Vec<slint::SharedString> = state
        .row_titles
        .iter()
        .map(|row| slint::SharedString::from(row.as_str()))
        .collect();
    props.set_rows(slint::ModelRc::new(slint::VecModel::from(rows)));
    props.set_current_row(state.current_row);
    props.set_up_enabled(state.up_enabled());
    props.set_down_enabled(state.down_enabled());
    props.set_remove_enabled(state.remove_enabled());
    let conditions: Vec<slint::SharedString> = state
        .condition_options()
        .iter()
        .map(|(_, label)| slint::SharedString::from(label.as_str()))
        .collect();
    props.set_condition_model(slint::ModelRc::new(slint::VecModel::from(conditions)));
    props.set_condition_index(state.condition_index());
    props.set_argument_text(state.argument.as_str().into());
    let choices: Vec<slint::SharedString> = state
        .argument_choices
        .iter()
        .map(|choice| slint::SharedString::from(choice.as_str()))
        .collect();
    props.set_argument_choices(slint::ModelRc::new(slint::VecModel::from(choices)));
    props.set_argument_visible(state.argument_visible);
    props.set_argument_placeholder(state.argument_placeholder.as_str().into());
    props.set_destination_label(
        if state.kind == "directory" {
            tr(
                indonesian,
                "Subfolders: one folder level per line (blank = base folder)",
                "Subfolder: satu tingkat folder per baris (kosong = folder utama)",
            )
        } else {
            tr(indonesian, "File name pattern", "Pola nama file")
        }
        .into(),
    );
    props.set_destination_text(state.destination.as_str().into());
    props.set_destination_multiline(state.kind == "directory");
    props.set_destination_placeholder(
        if state.kind == "directory" {
            format!("{}\nSelected", state.site)
        } else {
            "{id|filename}.{extension}".to_owned()
        }
        .into(),
    );
    props.set_preview_text(state.preview.as_str().into());
    props.set_preview_error(state.preview_error);
    props.set_update_enabled(state.update_enabled);
    props.set_reset_enabled(state.explicit);
    props.set_help_text(
        tr(
            indonesian,
            "Text matching is case-sensitive. Metadata fields vary between websites; missing fields do not match new text rules. Advanced imported conditions remain intact and are never executed in this editor.",
            "Pencocokan teks membedakan huruf besar/kecil. Field metadata berbeda tiap situs; field yang tidak tersedia tidak cocok dengan aturan teks baru. Kondisi lanjutan dari config tetap utuh dan tidak dijalankan di editor.",
        )
        .into(),
    );
}

/// Open (initialize and display) one path-rules editor; returns the
/// state the host keeps for the callbacks.
pub fn open_path_rules_editor(
    window: &AppWindow,
    kind: &str,
    value: Option<&Value>,
    explicit: bool,
    site: &str,
    indonesian: bool,
) -> PathRulesState {
    let state = PathRulesState::new(kind, value, explicit, site, indonesian);
    sync_path_rules(window, &state);
    state
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filename_state(value: Option<&Value>) -> PathRulesState {
        PathRulesState::new("filename", value, true, "pixiv", false)
    }

    #[test]
    fn rule_condition_builds_python_expressions() {
        assert_eq!(rule_condition("otherwise", ""), Ok(String::new()));
        assert_eq!(
            rule_condition("images", ""),
            Ok("extension in ('jpg', 'jpeg', 'png', 'gif', 'webp', 'avif', 'bmp', 'tif', 'tiff', 'heic', 'heif')".to_owned())
        );
        assert_eq!(
            rule_condition("extension", "JPG, png"),
            Ok("extension in ('jpg', 'png')".to_owned())
        );
        assert_eq!(
            rule_condition("subcategory", "  favorite "),
            Ok("subcategory == 'favorite'".to_owned())
        );
        assert_eq!(
            rule_condition("title", "nature"),
            Ok("'nature' in str(locals().get('title') or '')".to_owned())
        );
        assert_eq!(
            rule_condition("content", "a'b"),
            Ok("\"a'b\" in str(locals().get('content') or '')".to_owned())
        );
        assert!(rule_condition("title", "   ").is_err());
        assert!(rule_condition("advanced", "x").is_err());
        // Python splits on whitespace too, so both words become extensions.
        assert_eq!(
            rule_condition("extension", "bad ext"),
            Ok("extension in ('bad', 'ext')".to_owned())
        );
        assert!(rule_condition("extension", "bad!ext").is_err());
    }

    #[test]
    fn read_rule_condition_recognizes_supported_forms_only() {
        assert_eq!(
            read_rule_condition(""),
            ("otherwise".to_owned(), String::new())
        );
        assert_eq!(
            read_rule_condition("extension in ('png', 'jpg')"),
            ("extension".to_owned(), "png, jpg".to_owned())
        );
        let images = rule_condition("images", "").expect("image rule");
        assert_eq!(read_rule_condition(&images).0, "images");
        assert_eq!(
            read_rule_condition("extension in ('webp',)"),
            ("extension".to_owned(), "webp".to_owned())
        );
        assert_eq!(
            read_rule_condition("subcategory == 'favorite'"),
            ("subcategory".to_owned(), "favorite".to_owned())
        );
        assert_eq!(
            read_rule_condition("extension == 'mp4'"),
            ("extension".to_owned(), "mp4".to_owned())
        );
        assert_eq!(
            read_rule_condition("'nature' in title"),
            ("title".to_owned(), "nature".to_owned())
        );
        assert_eq!(
            read_rule_condition("'nature' in str(locals().get('title') or '')"),
            ("title".to_owned(), "nature".to_owned())
        );
        assert_eq!(
            read_rule_condition("'x' in str(locals().get('description') or '')"),
            ("description".to_owned(), "x".to_owned())
        );
        for advanced in [
            "subcategory == favorite", // not a literal
            "extension == 'bad ext'",  // invalid extension
            "title == 'x'",            // unsupported field
            "'x' in other",            // unsupported right side
            "lambda: 1",               // arbitrary expression
        ] {
            assert_eq!(
                read_rule_condition(advanced),
                ("advanced".to_owned(), String::new()),
                "{advanced}"
            );
        }
    }

    #[test]
    fn condition_options_depend_on_the_editor_kind() {
        let filename: Vec<String> = condition_options(false, "filename")
            .into_iter()
            .map(|(key, _)| key)
            .collect();
        assert_eq!(
            filename,
            [
                "otherwise",
                "title",
                "content",
                "description",
                "subcategory",
                "images",
                "videos",
                "audio",
                "extension",
                "advanced"
            ]
        );
        let directory: Vec<String> = condition_options(true, "directory")
            .into_iter()
            .map(|(key, _)| key)
            .collect();
        assert_eq!(
            directory,
            [
                "otherwise",
                "title",
                "content",
                "description",
                "subcategory",
                "advanced"
            ]
        );
        assert_eq!(condition_options(false, "directory")[0].1, "Otherwise");
        assert_eq!(condition_options(true, "directory")[0].1, "Selain itu");
    }

    #[test]
    fn rules_from_value_and_summary_match_python() {
        assert!(rules_from_value(&Value::Null).is_empty());
        assert_eq!(
            rules_from_value(&json!({"a": ["x"]})),
            vec![("a".to_owned(), json!(["x"]))]
        );
        assert_eq!(
            rules_from_value(&json!("v")),
            vec![(String::new(), json!("v"))]
        );
        assert_eq!(destination_summary(&json!(["a", "b"])), "a / b");
        assert_eq!(destination_summary(&json!("a\nb")), "a\nb");
        assert_eq!(destination_summary(&json!(5)), "5");
    }

    #[test]
    fn constructor_loads_rules_and_selects_the_first() {
        let key = rule_condition("images", "").expect("image rule");
        let mut rules = Map::new();
        rules.insert(key, json!("{id|filename}.{extension}"));
        let value = Value::Object(rules);
        let state = filename_state(Some(&value));
        assert_eq!(state.rules.len(), 1);
        assert_eq!(state.current_row, 0);
        assert_eq!(state.active_row, 0);
        assert_eq!(state.condition, "images");
        assert_eq!(state.argument, FILE_TYPES[0].1.join(", "));
        assert_eq!(state.destination, "{id|filename}.{extension}");
        assert!(state.row_titles[0].starts_with("Image file → "));
        assert!(state.preview.starts_with("Example result"));
        assert_eq!(state.title(""), "Otherwise");
        assert_eq!(state.title("lambda: 1"), "Advanced condition (preserved)");
    }

    #[test]
    fn empty_value_has_no_rows_and_default_form() {
        let state = PathRulesState::new("filename", None, false, "pixiv", false);
        assert!(state.rules.is_empty());
        assert_eq!(state.current_row, -1);
        assert_eq!(state.active_row, -1);
        assert_eq!(state.condition, "otherwise");
        assert!(state.base_remove);
        assert!(state.destination.is_empty());
    }

    #[test]
    fn form_edits_publish_snapshots() {
        let mut state = filename_state(Some(&json!({"": "{id}.{extension}"})));
        state.destination = "{id|filename}.{extension}".to_owned();
        let change = state.edit_destination().expect("form change");
        assert!(state.form_dirty);
        assert_eq!(
            change.payload.get("path_rule_form"),
            Some(&Value::Bool(true))
        );
        assert_eq!(
            change.payload.get("destination"),
            Some(&json!("{id|filename}.{extension}"))
        );
        assert_eq!(change.payload.get("row"), Some(&json!(0)));

        let mut directory = PathRulesState::new(
            "directory",
            Some(&json!({"": ["a", "b"]})),
            true,
            "pixiv",
            false,
        );
        directory.destination = "x\ny".to_owned();
        let change = directory.edit_destination().expect("form change");
        assert_eq!(change.payload.get("destination"), Some(&json!(["x", "y"])));
    }

    #[test]
    fn update_rule_commits_the_form_and_validates() {
        let mut state = filename_state(Some(&json!({"": "{id}.{extension}"})));
        state.condition = "title".to_owned();
        state.condition_changed = true;
        state.argument = "nature".to_owned();
        state.destination = "{id}_nature.{extension}".to_owned();
        let change = state.update_rule().expect("committed rule");
        assert!(!state.form_dirty);
        assert_eq!(state.rules.len(), 1);
        assert_eq!(
            state.rules[0].0,
            "'nature' in str(locals().get('title') or '')"
        );
        assert_eq!(
            change.payload,
            json!({
                "'nature' in str(locals().get('title') or '')": "{id}_nature.{extension}"
            })
        );

        // An invalid value keeps the form dirty and shows the error.
        state.condition_changed = true;
        state.condition = "extension".to_owned();
        state.argument = "not an ext!".to_owned();
        state.form_dirty = true;
        assert!(state.update_rule().is_none());
        assert!(state.form_dirty);
        assert!(state.preview.contains("Enter extensions"));
    }

    #[test]
    fn duplicate_conditions_and_empty_patterns_are_rejected() {
        let mut state = filename_state(Some(&json!({"": "{id}.{extension}"})));
        state.form_dirty = true;
        state.condition_changed = true;
        state.condition = "otherwise".to_owned();
        // Simulate a fresh, unselected rule (row -1) so Otherwise clashes
        // with the existing fallback rule.
        state.active_row = -1;
        assert!(state.update_rule().is_none());
        assert!(state.preview.contains("This condition already has a rule"));

        let mut blank = filename_state(Some(&json!({"": "{id}.{extension}"})));
        blank.form_dirty = true;
        blank.condition_changed = true;
        blank.condition = "title".to_owned();
        blank.argument = "nature".to_owned();
        blank.active_row = -1;
        blank.destination.clear();
        assert!(blank.update_rule().is_none());
        assert_eq!(
            blank.preview,
            "Enter a file name pattern / Masukkan pola nama file"
        );
    }

    #[test]
    fn default_key_must_be_unique_and_nonempty() {
        let snapshot = json!({
            "rules": [],
            "row": -1,
            "condition": "otherwise",
            "argument": "",
            "condition_changed": false,
            "destination": "{id}.{extension}",
            "kind": "filename"
        });
        let state = filename_state(None);
        assert!(state.parse_snapshot_value(&snapshot).is_ok());
        // Otherwise (empty name) is allowed for a fresh rule.
        let mut named = snapshot.clone();
        named["condition"] = json!("title");
        named["argument"] = json!("x");
        assert!(state.parse_snapshot_value(&named).is_ok());
    }

    #[test]
    fn new_rule_starts_a_title_form() {
        let mut state = filename_state(None);
        let change = state.new_rule().expect("published form");
        assert_eq!(state.active_row, -1);
        assert_eq!(state.condition, "title");
        assert!(state.condition_changed);
        assert!(state.form_dirty);
        assert!(state.preview.starts_with("Fill the condition"));
        assert_eq!(change.payload.get("row"), Some(&json!(-1)));
    }

    #[test]
    fn dirty_form_is_committed_before_switching_rows() {
        let mut state = filename_state(Some(&json!({
            "": "{id}.{extension}",
            "subcategory == 'x'": ["a"]
        })));
        state.current_row = 1;
        let _ = state.select_rule();
        state.destination = "changed".to_owned();
        let _ = state.edit_destination();
        state.current_row = 0;
        let change = state.select_rule().expect("dirty form committed");
        assert!(!state.form_dirty);
        assert!(change.payload.is_object());
        assert_eq!(state.rules[1].1, json!("changed"));
    }

    #[test]
    fn invalid_dirty_form_keeps_the_active_row() {
        let mut state = filename_state(Some(&json!({"": "{id}.{extension}"})));
        state.form_dirty = true;
        state.condition_changed = true;
        state.condition = "extension".to_owned();
        state.argument = "jpg' or True".to_owned();
        state.current_row = -1;
        assert!(state.select_rule().is_none());
        assert_eq!(state.current_row, state.active_row);
        assert!(state.preview.contains("Enter extensions"));
    }

    #[test]
    fn move_remove_and_discard_edit_rules() {
        let mut state = filename_state(Some(&json!({
            "": "{id}.{extension}",
            "subcategory == 'x'": "b"
        })));
        state.current_row = 0;
        let _ = state.select_rule();
        let change = state.move_rule(1).expect("moved");
        assert!(change.payload.is_object());
        assert_eq!(state.rules[0].0, "subcategory == 'x'");
        assert_eq!(state.current_row, 1);

        let change = state.remove_rule().expect("removed");
        assert!(change.payload.is_object());
        assert_eq!(state.rules.len(), 1);
        assert_eq!(state.current_row, 0);

        state.destination = "dirty".to_owned();
        let _ = state.edit_destination();
        let change = state.discard_edit();
        assert!(!state.form_dirty);
        // The base was updated by the last commit, so the remaining rule
        // is the one discard restores.
        assert_eq!(change.payload, json!({"subcategory == 'x'": "b"}));
        assert!(!change.remove);
    }

    #[test]
    fn discard_restores_the_base_and_its_remove_flag() {
        let mut state = PathRulesState::new("filename", None, false, "pixiv", false);
        let change = state.discard_edit();
        assert_eq!(change.payload, Value::Null);
        assert!(change.remove);
    }

    #[test]
    fn fill_example_replaces_rules_for_both_kinds() {
        let mut directory = PathRulesState::new("directory", None, true, "pixiv", false);
        let change = directory.fill_example().expect("example committed");
        assert!(change.payload.is_object());
        assert_eq!(directory.rules.len(), 2);
        assert_eq!(directory.rules[0].1, json!(["pixiv", "Nature"]));
        assert_eq!(directory.rules[1].0, "");

        let mut filename = filename_state(None);
        let _ = filename.fill_example();
        assert_eq!(filename.rules.len(), 3);
        assert!(filename.rules[0].0.starts_with("extension in"));
        assert_eq!(
            filename.rules[0].1,
            json!("{id|filename}_image.{extension}")
        );
    }

    #[test]
    fn snapshot_can_be_restored_into_the_form() {
        let mut state = filename_state(Some(&json!({"": "{id}.{extension}"})));
        state.condition_changed = true;
        state.condition = "subcategory".to_owned();
        state.argument = "favorite".to_owned();
        state.destination = "draft".to_owned();
        state.form_dirty = true;
        let snapshot = state.snapshot_value();
        let mut restored = filename_state(None);
        restored.restore_snapshot(&snapshot);
        assert!(restored.form_dirty);
        assert_eq!(restored.condition, "subcategory");
        assert_eq!(restored.argument, "favorite");
        assert_eq!(restored.destination, "draft");
        assert!(restored.condition_changed);
        assert_eq!(restored.base_value, json!({"": "{id}.{extension}"}));
    }

    #[test]
    fn validate_rules_checks_the_destination_type() {
        assert!(
            PathRulesState::validate_rules(&[("".to_owned(), json!(["a", "b"]))], "directory")
                .is_ok()
        );
        assert!(
            PathRulesState::validate_rules(&[("".to_owned(), json!("a"))], "directory").is_err()
        );
        assert!(PathRulesState::validate_rules(&[("".to_owned(), json!("a"))], "filename").is_ok());
        assert_eq!(
            PathRulesState::validate_rules(&[("".to_owned(), json!([1]))], "directory"),
            Err("A saved rule has an invalid value. Use All settings or Fill an example / Nilai aturan tidak valid. Gunakan Semua pengaturan atau Isi contoh".to_owned())
        );
    }

    #[test]
    fn preview_and_argument_visibility_follow_the_condition() {
        let mut state = filename_state(Some(&json!({"": "{id}.{extension}"})));
        state.condition = "extension".to_owned();
        state.argument = "jpg".to_owned();
        state.show_preview();
        assert!(state.argument_visible);
        assert_eq!(state.argument_placeholder, "jpg, png, mp4");
        assert!(state.update_enabled);
        state.condition = "advanced".to_owned();
        state.condition_changed = true;
        state.show_preview();
        assert!(!state.argument_visible);
        assert!(!state.update_enabled);
    }

    #[test]
    fn condition_changes_publish_and_track_change_state() {
        let mut state = filename_state(Some(&json!({"": "{id}.{extension}"})));
        assert_eq!(state.condition_index(), 0); // Otherwise is first
        state.condition = "subcategory".to_owned();
        let change = state.change_condition().expect("published");
        assert!(state.condition_changed);
        assert!(
            change
                .payload
                .get("path_rule_form")
                .and_then(Value::as_bool)
                == Some(true)
        );
        assert!(!state.argument_choices.is_empty() || state.site.is_empty());
        state.argument = "post".to_owned();
        let change = state.change_argument().expect("published");
        assert_eq!(
            change.payload.get("argument"),
            Some(&Value::String("post".to_owned()))
        );
        assert!(!state.up_enabled()); // first row
        assert_eq!(
            state.down_enabled(),
            state.current_row >= 0 && state.current_row < state.rules.len() as i32 - 1
        );
        assert_eq!(state.remove_enabled(), state.current_row >= 0);
    }

    #[test]
    fn indonesian_preview_strings() {
        let mut state = PathRulesState::new("filename", None, true, "pixiv", true);
        state.destination = "plain".to_owned();
        state.show_preview();
        assert_eq!(
            state.preview,
            "Contoh hasil ketika aturan cocok (data ilustrasi): plain"
        );
        state.destination = "{x|advanced}".to_owned();
        state.show_preview();
        assert_eq!(
            state.preview,
            "Pola lanjutan dipertahankan; hasil nyata mengikuti metadata situs ini."
        );
    }
}
