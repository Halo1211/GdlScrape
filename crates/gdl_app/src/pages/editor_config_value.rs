//! Structured config value editor view-model.
//!
//! Port of `gallery_dl_app/config_value_editor.py`
//! (`StructuredConfigEditor`): edit JSON lists and objects through rows
//! instead of JSON punctuation.  The state mirrors the Python widget
//! fields; `snapshot`/`parse_snapshot` are a faithful pair so a draft
//! can be saved and restored.
//!
//! The Slint component lives in `ui/editor_config_value.slint`
//! (`ConfigValueEditor` plus the `ConfigValueProps` global).

// Consumed by the Composer Site Config Studio host
// (`pages::composer::init_*_editor` + callback registration).

#[cfg(test)]
use std::collections::BTreeMap;

use serde_json::{Map, Value};

fn tr(indonesian: bool, english: &str, indonesian_text: &str) -> String {
    if indonesian {
        indonesian_text.to_owned()
    } else {
        english.to_owned()
    }
}

/// Row value kinds offered by the per-row combo, in Python order.
pub const ROW_KINDS: [&str; 6] = ["text", "boolean", "integer", "number", "json", "null"];

/// Label for a row kind (`Teks`, `Ya / Tidak`, ...).
pub fn row_kind_label(kind: &str, indonesian: bool) -> String {
    match kind {
        "boolean" => tr(indonesian, "Yes / No", "Ya / Tidak"),
        "integer" => tr(indonesian, "Whole number", "Bilangan bulat"),
        "number" => tr(indonesian, "Number", "Angka"),
        "json" => "JSON".to_owned(),
        "null" => "Null".to_owned(),
        _ => tr(indonesian, "Text", "Teks"),
    }
}

pub fn row_kind_labels(indonesian: bool) -> Vec<String> {
    ROW_KINDS
        .iter()
        .map(|kind| row_kind_label(kind, indonesian))
        .collect()
}

pub fn row_kind_index(kind: &str) -> i32 {
    ROW_KINDS
        .iter()
        .position(|item| *item == kind)
        .map_or(0, |index| index as i32)
}

/// Mode label for the top-level combo (`List of items`, ...).
pub fn mode_label(mode: &str, indonesian: bool) -> String {
    match mode {
        "list" => tr(indonesian, "List of items", "Daftar item"),
        "object" => tr(
            indonesian,
            "Name → replacement / value",
            "Nama → pengganti / nilai",
        ),
        "text" => tr(indonesian, "Text value", "Nilai teks"),
        "boolean" => tr(indonesian, "Enable / disable", "Aktifkan / nonaktifkan"),
        "integer" => tr(indonesian, "Whole number", "Bilangan bulat"),
        "number" => tr(indonesian, "Number", "Angka"),
        "null" => tr(indonesian, "No value (null)", "Tanpa nilai (null)"),
        other => other.to_owned(),
    }
}

/// Mode chosen for a whole value (`set_value`): lists and objects keep
/// their container mode instead of the row-level `json` kind.
pub fn detect_mode(value: &Value) -> &'static str {
    match value {
        Value::Object(_) => "object",
        Value::Array(_) => "list",
        Value::Bool(_) => "boolean",
        Value::Number(number) if number.is_i64() || number.is_u64() => "integer",
        Value::Number(_) => "number",
        Value::Null => "null",
        Value::String(_) => "text",
    }
}

/// Kind for one table row (`add_row`).
pub fn detect_row_kind(value: &Value) -> &'static str {
    match value {
        Value::Bool(_) => "boolean",
        Value::Number(number) if number.is_i64() || number.is_u64() => "integer",
        Value::Number(_) => "number",
        Value::Array(_) | Value::Object(_) => "json",
        Value::Null => "null",
        Value::String(_) => "text",
    }
}

/// Python `json.dumps(value, ensure_ascii=False)` with default separators.
pub fn python_json_dumps(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(flag) => if *flag { "true" } else { "false" }.to_owned(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_owned()),
        Value::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(python_json_dumps)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Object(map) => format!(
            "{{{}}}",
            map.iter()
                .map(|(key, item)| format!(
                    "{}: {}",
                    serde_json::to_string(key).unwrap_or_else(|_| "\"\"".to_owned()),
                    python_json_dumps(item)
                ))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// Python `repr()` of a JSON value (used for container samples).
pub fn python_repr_value(value: &Value) -> String {
    match value {
        Value::Null => "None".to_owned(),
        Value::Bool(flag) => if *flag { "True" } else { "False" }.to_owned(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => crate::pages::editor_content_filter::python_repr_str(text),
        Value::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(python_repr_value)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Object(map) => format!(
            "{{{}}}",
            map.iter()
                .map(|(key, item)| format!(
                    "{}: {}",
                    crate::pages::editor_content_filter::python_repr_str(key),
                    python_repr_value(item)
                ))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// Python `str(value)`.
pub fn python_str(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => python_repr_value(other),
    }
}

fn truncate_chars(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

/// One editable row of the value table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigValueRow {
    pub name: String,
    /// Row kind key, one of [`ROW_KINDS`].
    pub kind: String,
    /// Raw editor text for the value.
    pub value: String,
    /// Password echo is used for sensitive option names.
    pub sensitive: bool,
    /// Editable-combo choices (only for list mode with item choices).
    pub choices: Vec<String>,
}

/// Parsed/restored editor content (`snapshot`/`set_snapshot`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConfigValueSnapshot {
    pub mode: String,
    pub allow_default_key: bool,
    pub raw: String,
    /// `(name, kind, raw value)` per row.
    pub rows: Vec<(String, String, String)>,
}

/// Result of `explain`: the summary line under the table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigValueExplanation {
    pub visible: bool,
    pub text: String,
    pub error: bool,
}

/// State of one structured editor instance.
#[derive(Clone, Debug, PartialEq)]
pub struct ConfigValueState {
    pub indonesian: bool,
    pub allowed_types: Vec<String>,
    pub string_items: bool,
    pub item_choices: Vec<Value>,
    pub example: Option<Value>,
    pub hint: String,
    pub name_hint: String,
    pub value_hint: String,
    pub allow_default_key: bool,
    pub mode: String,
    pub raw: String,
    pub boolean: bool,
    pub rows: Vec<ConfigValueRow>,
    pub selected_row: i32,
}

/// Arguments for [`ConfigValueState::configure`] (Python kwargs).
pub struct ConfigValueConfigure<'a> {
    pub allowed_types: Vec<String>,
    pub string_items: bool,
    pub item_choices: Vec<Value>,
    pub hint: &'a str,
    pub example: Option<Value>,
    pub name_hint: &'a str,
    pub value_hint: &'a str,
    pub allow_default_key: bool,
}

impl ConfigValueState {
    /// Python constructor defaults (`allowed_types=("list", "object")`).
    pub fn new(indonesian: bool) -> Self {
        Self {
            indonesian,
            allowed_types: vec!["list".to_owned(), "object".to_owned()],
            string_items: false,
            item_choices: Vec::new(),
            example: None,
            hint: String::new(),
            name_hint: String::new(),
            value_hint: String::new(),
            allow_default_key: false,
            mode: "list".to_owned(),
            raw: String::new(),
            boolean: false,
            rows: Vec::new(),
            selected_row: -1,
        }
    }

    /// Python `configure`: replace the type menu and hints.
    pub fn configure(&mut self, options: ConfigValueConfigure<'_>) {
        self.string_items = options.string_items;
        self.item_choices = options.item_choices;
        self.example = options.example;
        self.name_hint = options.name_hint.to_owned();
        self.value_hint = options.value_hint.to_owned();
        self.allow_default_key = options.allow_default_key;
        self.allowed_types = if options.allowed_types.is_empty() {
            vec!["list".to_owned(), "object".to_owned()]
        } else {
            options.allowed_types
        };
        if !options.hint.is_empty() {
            self.hint = options.hint.to_owned();
        }
        // Python clears and refills the type combo, so the first allowed
        // type becomes selected again.
        self.mode = self
            .allowed_types
            .first()
            .cloned()
            .unwrap_or_else(|| "list".to_owned());
    }

    pub fn kind_labels(&self) -> Vec<String> {
        self.allowed_types
            .iter()
            .map(|kind| mode_label(kind, self.indonesian))
            .collect()
    }

    pub fn kind_index(&self) -> i32 {
        self.allowed_types
            .iter()
            .position(|kind| kind == &self.mode)
            .map_or(0, |index| index as i32)
    }

    pub fn select_kind(&mut self, index: usize) {
        if let Some(kind) = self.allowed_types.get(index) {
            self.mode = kind.clone();
        }
    }

    /// Help label text: explicit hint or the Python default.
    pub fn help_text(&self) -> String {
        if !self.hint.is_empty() {
            return self.hint.clone();
        }
        tr(
            self.indonesian,
            "List: one item per row. Named values: enter a name and its value. Use default if no change is needed.",
            "Daftar: satu item per baris. Pasangan: isi nama dan nilainya. Pakai bawaan jika tidak perlu diubah.",
        )
    }

    pub fn scalar_placeholder(&self) -> String {
        if !self.value_hint.is_empty() {
            return self.value_hint.clone();
        }
        tr(self.indonesian, "Enter a value", "Masukkan nilai")
    }

    pub fn name_placeholder(&self) -> String {
        if !self.name_hint.is_empty() {
            return self.name_hint.clone();
        }
        tr(self.indonesian, "Name, e.g. jpeg", "Nama, mis. jpeg")
    }

    pub fn value_placeholder(&self) -> String {
        if !self.value_hint.is_empty() {
            return self.value_hint.clone();
        }
        tr(self.indonesian, "Enter one item", "Isi satu item")
    }

    pub fn boolean_model(&self) -> Vec<String> {
        vec![
            tr(self.indonesian, "Enabled", "Aktif"),
            tr(self.indonesian, "Disabled", "Nonaktif"),
        ]
    }

    pub fn name_column_visible(&self) -> bool {
        self.mode != "list"
    }

    pub fn kind_column_visible(&self) -> bool {
        !((self.mode == "list" || self.mode == "object") && self.string_items)
    }

    pub fn table_visible(&self) -> bool {
        self.mode == "list" || self.mode == "object"
    }

    pub fn scalar_visible(&self) -> bool {
        matches!(self.mode.as_str(), "text" | "integer" | "number")
    }

    pub fn boolean_visible(&self) -> bool {
        self.mode == "boolean"
    }

    pub fn example_visible(&self) -> bool {
        (self.mode == "list" || self.mode == "object")
            && self
                .example
                .as_ref()
                .is_some_and(|value| value.is_object() || value.is_array())
    }

    /// Add one row (`add_row`), selecting it like `setCurrentCell`.
    pub fn add_row(&mut self, name: &str, value: &Value) {
        let kind = detect_row_kind(value).to_owned();
        let raw = match value {
            Value::String(text) => text.clone(),
            other => python_json_dumps(other),
        };
        let choices = if !self.item_choices.is_empty() && self.mode == "list" {
            self.item_choices.iter().map(python_str).collect()
        } else {
            Vec::new()
        };
        self.rows.push(ConfigValueRow {
            name: name.to_owned(),
            kind,
            value: raw,
            sensitive: gdl_core::is_sensitive_option_key(name),
            choices,
        });
        self.selected_row = self.rows.len() as i32 - 1;
    }

    pub fn remove_row(&mut self) {
        let row = self.selected_row;
        if row < 0 || row as usize >= self.rows.len() {
            return;
        }
        self.rows.remove(row as usize);
        if self.rows.is_empty() {
            self.selected_row = -1;
        } else if row as usize >= self.rows.len() {
            self.selected_row = self.rows.len() as i32 - 1;
        }
    }

    pub fn select_row(&mut self, row: i32) {
        self.selected_row = if row >= 0 && (row as usize) < self.rows.len() {
            row
        } else {
            -1
        };
    }

    pub fn set_row_name(&mut self, row: usize, name: &str) {
        if let Some(entry) = self.rows.get_mut(row) {
            entry.name = name.to_owned();
            self.update_names();
        }
    }

    pub fn set_row_kind(&mut self, row: usize, kind: &str) {
        if let Some(entry) = self.rows.get_mut(row) {
            entry.kind = kind.to_owned();
        }
    }

    pub fn set_row_value(&mut self, row: usize, value: &str) {
        if let Some(entry) = self.rows.get_mut(row) {
            entry.value = value.to_owned();
        }
    }

    /// Re-derive password echo from the current names (`update_names`).
    pub fn update_names(&mut self) {
        for row in &mut self.rows {
            row.sensitive = gdl_core::is_sensitive_option_key(&row.name);
        }
    }

    /// Load a whole value (`set_value`).
    pub fn set_value(&mut self, value: &Value) {
        self.rows.clear();
        self.selected_row = -1;
        let mode = detect_mode(value).to_owned();
        if !self.allowed_types.contains(&mode) {
            self.allowed_types.push(mode.clone());
        }
        self.mode = mode;
        self.raw = match value {
            Value::String(text) => text.clone(),
            other => python_json_dumps(other),
        };
        if let Value::Bool(flag) = value {
            self.boolean = *flag;
        }
        match value {
            Value::Object(map) => {
                for (name, item) in map {
                    self.add_row(name, item);
                }
            }
            Value::Array(items) => {
                for item in items {
                    self.add_row("", item);
                }
            }
            _ => {}
        }
    }

    /// Fill the configured example (`fill_example`).
    pub fn fill_example(&mut self) {
        if let Some(example) = self.example.clone() {
            self.set_value(&example);
        }
    }

    /// Raw editor state (`snapshot`).
    pub fn snapshot(&self) -> ConfigValueSnapshot {
        ConfigValueSnapshot {
            mode: self.mode.clone(),
            allow_default_key: self.allow_default_key,
            raw: if self.mode == "boolean" {
                python_json_dumps(&Value::Bool(self.boolean))
            } else {
                self.raw.clone()
            },
            rows: self
                .rows
                .iter()
                .map(|row| (row.name.clone(), row.kind.clone(), row.value.clone()))
                .collect(),
        }
    }

    /// Restore a snapshot (`set_snapshot`); the widget's own
    /// `allow_default_key` setting is kept, as in Python.
    /// Test-facing parity API: the Slint host re-initializes from the
    /// plain draft value instead of snapshots.
    #[cfg(test)]
    pub fn set_snapshot(&mut self, snapshot: &ConfigValueSnapshot) {
        self.rows.clear();
        self.selected_row = -1;
        if !self.allowed_types.contains(&snapshot.mode) {
            self.allowed_types.push(snapshot.mode.clone());
        }
        self.mode = snapshot.mode.clone();
        self.raw = snapshot.raw.clone();
        if snapshot.mode == "boolean" {
            self.boolean = snapshot.raw == "true";
        }
        for (name, kind, raw) in &snapshot.rows {
            self.add_row(name, &Value::String(raw.clone()));
            if let Some(row) = self.rows.last_mut() {
                row.kind.clone_from(kind);
                row.value.clone_from(raw);
                row.sensitive = gdl_core::is_sensitive_option_key(name);
            }
        }
    }

    /// Convert one snapshot to a JSON value (`parse_snapshot`).
    pub fn parse_snapshot(snapshot: &ConfigValueSnapshot) -> Result<Value, String> {
        if snapshot.mode != "list" && snapshot.mode != "object" {
            return gdl_composer::parse_typed_config_value(&snapshot.raw, &snapshot.mode);
        }
        let named = snapshot.mode == "object";
        let mut result = if named {
            Value::Object(Map::new())
        } else {
            Value::Array(Vec::new())
        };
        for (offset, (name, kind, raw)) in snapshot.rows.iter().enumerate() {
            let index = offset + 1;
            let value = gdl_composer::parse_typed_config_value(raw, kind)
                .map_err(|error| format!("Row {index}: {error}"))?;
            if named {
                let Some(map) = result.as_object_mut() else {
                    return Err(format!("Row {index}: value must be an object"));
                };
                if map.contains_key(name) {
                    return Err(format!(
                        "Row {index}: names must be unique (only one default row is allowed)"
                    ));
                }
                if name.is_empty() && !snapshot.allow_default_key {
                    return Err(format!("Row {index}: enter a unique, nonempty name"));
                }
                map.insert(name.clone(), value);
            } else if let Some(items) = result.as_array_mut() {
                items.push(value);
            }
        }
        Ok(result)
    }

    pub fn value(&self) -> Result<Value, String> {
        Self::parse_snapshot(&self.snapshot())
    }

    /// Summary line under the table (`explain_value`).
    pub fn explain(&self) -> ConfigValueExplanation {
        if self.mode != "list" && self.mode != "object" {
            // Scalar modes have no table, but a parse error must still be
            // shown: the draft update ignores invalid input, so without
            // this the edit would silently do nothing.
            return match self.value() {
                Ok(_) => ConfigValueExplanation {
                    visible: false,
                    text: String::new(),
                    error: false,
                },
                Err(error) => ConfigValueExplanation {
                    visible: true,
                    text: format!(
                        "{}: {error}",
                        if self.indonesian {
                            "Nilai tidak valid"
                        } else {
                            "Invalid value"
                        }
                    ),
                    error: true,
                },
            };
        }
        let value = match self.value() {
            Ok(value) => value,
            Err(error) => {
                return ConfigValueExplanation {
                    visible: true,
                    text: format!(
                        "{}: {error}",
                        if self.indonesian {
                            "Periksa isi baris"
                        } else {
                            "Check the row contents"
                        }
                    ),
                    error: true,
                };
            }
        };
        let (caption, samples) = if let Some(map) = value.as_object() {
            let samples = map
                .iter()
                .take(3)
                .map(|(name, item)| {
                    let label = if name.is_empty() {
                        if self.indonesian {
                            "Jika kondisi lain tidak cocok"
                        } else {
                            "Otherwise"
                        }
                    } else {
                        name.as_str()
                    };
                    let display = if gdl_core::is_sensitive_option_key(name)
                        || gdl_config::contains_config_secrets(item)
                    {
                        "••••".to_owned()
                    } else {
                        truncate_chars(&python_str(item), 60)
                    };
                    format!("{label} → {display}")
                })
                .collect::<Vec<_>>();
            (
                if self.indonesian {
                    format!("{} pasangan akan disimpan", map.len())
                } else {
                    format!("{} name/value pair(s) will be saved", map.len())
                },
                samples,
            )
        } else {
            let items = value.as_array().cloned().unwrap_or_default();
            let samples = items
                .iter()
                .take(3)
                .map(|item| {
                    if gdl_config::contains_config_secrets(item) {
                        "••••".to_owned()
                    } else {
                        truncate_chars(&python_str(item), 60)
                    }
                })
                .collect::<Vec<_>>();
            (
                if self.indonesian {
                    format!("{} item akan disimpan", items.len())
                } else {
                    format!("{} item(s) will be saved", items.len())
                },
                samples,
            )
        };
        let text = if samples.is_empty() {
            caption
                + ". "
                + &tr(
                    self.indonesian,
                    "Click Add item if you need a custom value.",
                    "Klik Tambah item jika memerlukan nilai khusus.",
                )
        } else {
            format!("{caption}: {}", samples.join("; "))
        };
        ConfigValueExplanation {
            visible: true,
            text,
            error: false,
        }
    }

    /// Rows grouped as `(name, kind, raw)` for a UI table model.
    #[cfg(test)]
    pub fn row_tuples(&self) -> Vec<(String, String, String)> {
        self.rows
            .iter()
            .map(|row| (row.name.clone(), row.kind.clone(), row.value.clone()))
            .collect()
    }

    /// Snapshot of the value as `(mode -> value)` pairs, for tests that
    /// compare against the Python dict shape.
    #[cfg(test)]
    pub fn value_pairs(&self) -> BTreeMap<String, Value> {
        match self.value() {
            Ok(Value::Object(map)) => map.into_iter().collect(),
            _ => BTreeMap::new(),
        }
    }
}

// ---------------------------------------------------------------------------
// Slint glue (opener functions for the Composer dialog)
// ---------------------------------------------------------------------------

use crate::app::{AppWindow, ConfigValueProps, ConfigValueRowData};
use slint::ComponentHandle;

fn shared_strings(items: &[String]) -> slint::ModelRc<slint::SharedString> {
    let values: Vec<slint::SharedString> = items
        .iter()
        .map(|item| slint::SharedString::from(item.as_str()))
        .collect();
    slint::ModelRc::new(slint::VecModel::from(values))
}

/// Push one editor state into `ConfigValueProps`
/// (`ui/editor_config_value.slint`).
pub fn sync_config_value(window: &AppWindow, state: &ConfigValueState) {
    let props = window.global::<ConfigValueProps>();
    props.set_indonesian(state.indonesian);
    props.set_kind_model(shared_strings(&state.kind_labels()));
    props.set_kind_index(state.kind_index());
    props.set_kind_visible(state.allowed_types.len() > 1);
    props.set_help_text(state.help_text().as_str().into());
    props.set_scalar_text(state.raw.as_str().into());
    props.set_scalar_placeholder(state.scalar_placeholder().as_str().into());
    props.set_scalar_visible(state.scalar_visible());
    props.set_boolean_model(shared_strings(&state.boolean_model()));
    props.set_boolean_index(if state.boolean { 0 } else { 1 });
    props.set_boolean_visible(state.boolean_visible());
    props.set_name_header((if state.indonesian { "Nama" } else { "Name" }).into());
    props.set_kind_header(
        (if state.indonesian {
            "Jenis nilai"
        } else {
            "Value type"
        })
        .into(),
    );
    props.set_value_header((if state.indonesian { "Nilai" } else { "Value" }).into());
    props.set_table_visible(state.table_visible());
    props.set_name_column_visible(state.name_column_visible());
    props.set_kind_column_visible(state.kind_column_visible());
    let rows: Vec<ConfigValueRowData> = state
        .rows
        .iter()
        .map(|row| ConfigValueRowData {
            name: row.name.as_str().into(),
            kind_index: row_kind_index(&row.kind),
            value: row.value.as_str().into(),
            sensitive: row.sensitive,
            choices: shared_strings(&row.choices),
        })
        .collect();
    props.set_rows(slint::ModelRc::new(slint::VecModel::from(rows)));
    props.set_row_kind_model(shared_strings(&row_kind_labels(state.indonesian)));
    props.set_name_placeholder(state.name_placeholder().as_str().into());
    props.set_value_placeholder(state.value_placeholder().as_str().into());
    props.set_selected_row(state.selected_row);
    props.set_example_visible(state.example_visible());
    let explanation = state.explain();
    props.set_result_text(explanation.text.as_str().into());
    props.set_result_error(explanation.error);
}

/// Open (initialize and display) one structured value editor.
pub fn open_config_value_editor(window: &AppWindow, indonesian: bool) -> ConfigValueState {
    let state = ConfigValueState::new(indonesian);
    sync_config_value(window, &state);
    state
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn state() -> ConfigValueState {
        ConfigValueState::new(false)
    }

    #[test]
    fn modes_and_row_kinds_follow_python_type_checks() {
        assert_eq!(detect_mode(&json!({})), "object");
        assert_eq!(detect_mode(&json!([])), "list");
        assert_eq!(detect_mode(&json!(true)), "boolean");
        assert_eq!(detect_mode(&json!(3)), "integer");
        assert_eq!(detect_mode(&json!(3.5)), "number");
        assert_eq!(detect_mode(&json!(null)), "null");
        assert_eq!(detect_mode(&json!("x")), "text");
        // Row kinds map containers to JSON, not list/object.
        assert_eq!(detect_row_kind(&json!({"a": 1})), "json");
        assert_eq!(detect_row_kind(&json!([1])), "json");
        assert_eq!(detect_row_kind(&json!(true)), "boolean");
        assert_eq!(detect_row_kind(&json!(1.5)), "number");
    }

    #[test]
    fn json_dumps_matches_python_spacing_and_unicode() {
        assert_eq!(
            python_json_dumps(&json!({"a": 1, "b": [true, null, "x"], "c": "é"})),
            "{\"a\": 1, \"b\": [true, null, \"x\"], \"c\": \"é\"}"
        );
        assert_eq!(python_json_dumps(&json!(1.0)), "1.0");
        assert_eq!(python_json_dumps(&json!({})), "{}");
        assert_eq!(python_json_dumps(&json!([])), "[]");
    }

    #[test]
    fn python_str_and_repr_follow_python_shapes() {
        assert_eq!(python_str(&json!("plain")), "plain");
        assert_eq!(python_str(&json!(true)), "True");
        assert_eq!(python_str(&json!(null)), "None");
        assert_eq!(python_str(&json!(["a", 1])), "['a', 1]");
        assert_eq!(python_str(&json!({"k": "v"})), "{'k': 'v'}");
    }

    #[test]
    fn set_value_switches_mode_and_fills_rows() {
        let mut editor = state();
        editor.set_value(&json!({"jpeg": "jpg", "sensitive": {"api-key": "secret"}}));
        assert_eq!(editor.mode, "object");
        assert_eq!(editor.rows.len(), 2);
        assert_eq!(editor.rows[0].name, "jpeg");
        assert_eq!(editor.rows[0].kind, "text");
        assert_eq!(editor.rows[1].value, "{\"api-key\": \"secret\"}");
        assert_eq!(editor.selected_row, 1);
        assert!(editor.name_column_visible());
        assert!(editor.table_visible());

        editor.set_value(&json!(["a", 2, true]));
        assert_eq!(editor.mode, "list");
        assert_eq!(
            editor
                .rows
                .iter()
                .map(|row| row.kind.as_str())
                .collect::<Vec<_>>(),
            ["text", "integer", "boolean"]
        );
        assert!(!editor.name_column_visible());

        editor.set_value(&json!(false));
        assert_eq!(editor.mode, "boolean");
        assert!(!editor.boolean);
        assert!(!editor.table_visible());
        assert!(editor.boolean_visible());
    }

    #[test]
    fn unknown_mode_is_added_to_the_type_menu() {
        let mut editor = state();
        editor.set_value(&json!({"a": 1}));
        assert_eq!(editor.allowed_types, ["list", "object"]);
        editor.set_value(&json!(7));
        assert!(editor.allowed_types.contains(&"integer".to_owned()));
        assert_eq!(editor.kind_index(), 2);
        editor.select_kind(0);
        assert_eq!(editor.mode, "list");
    }

    #[test]
    fn snapshot_round_trips_through_set_snapshot() {
        let mut editor = state();
        editor.set_value(&json!({"a": "x", "b": [1, 2]}));
        let snapshot = editor.snapshot();
        assert_eq!(snapshot.mode, "object");
        assert_eq!(
            snapshot.rows[0],
            ("a".to_owned(), "text".to_owned(), "x".to_owned())
        );
        let mut restored = state();
        restored.set_snapshot(&snapshot);
        assert_eq!(restored.mode, "object");
        assert_eq!(restored.rows, editor.rows);
        assert_eq!(restored.value(), editor.value());
    }

    #[test]
    fn boolean_snapshot_uses_the_true_false_raw_value() {
        let mut editor = state();
        editor.set_value(&json!(true));
        editor.boolean = false;
        let snapshot = editor.snapshot();
        assert_eq!(snapshot.raw, "false");
        assert_eq!(
            ConfigValueState::parse_snapshot(&snapshot),
            Ok(json!(false))
        );
        let mut restored = state();
        restored.set_snapshot(&snapshot);
        assert!(!restored.boolean);
    }

    #[test]
    fn parse_snapshot_reports_row_errors_like_python() {
        let mut editor = state();
        editor.set_value(&json!({"name": "value"}));
        editor.set_row_value(0, "1"); // integer parse succeeds
        editor.set_row_kind(0, "integer");
        assert_eq!(editor.value(), Ok(json!({"name": 1})));

        editor.set_row_value(0, "not-a-number");
        assert_eq!(
            editor.value(),
            Err("Row 1: Enter a valid integer".to_owned())
        );

        let snapshot = ConfigValueSnapshot {
            mode: "object".to_owned(),
            allow_default_key: false,
            raw: String::new(),
            rows: vec![
                ("dup".to_owned(), "text".to_owned(), "a".to_owned()),
                ("dup".to_owned(), "text".to_owned(), "b".to_owned()),
            ],
        };
        assert_eq!(
            ConfigValueState::parse_snapshot(&snapshot),
            Err("Row 2: names must be unique (only one default row is allowed)".to_owned())
        );
        let snapshot = ConfigValueSnapshot {
            mode: "object".to_owned(),
            rows: vec![(String::new(), "text".to_owned(), "a".to_owned())],
            ..ConfigValueSnapshot::default()
        };
        assert_eq!(
            ConfigValueState::parse_snapshot(&snapshot),
            Err("Row 1: enter a unique, nonempty name".to_owned())
        );
        let allowed = ConfigValueSnapshot {
            allow_default_key: true,
            ..snapshot
        };
        assert_eq!(
            ConfigValueState::parse_snapshot(&allowed),
            Ok(json!({"": "a"}))
        );
    }

    #[test]
    fn explain_masks_secrets_and_truncates_samples() {
        let mut editor = state();
        editor.set_value(&json!({
            "password": "hunter2",
            "nested": {"api-key": "secret"},
            "plain": "short"
        }));
        let explanation = editor.explain();
        assert!(explanation.visible);
        assert!(!explanation.error);
        assert!(
            explanation
                .text
                .starts_with("3 name/value pair(s) will be saved: ")
        );
        assert!(explanation.text.contains("password → ••••"));
        assert!(explanation.text.contains("nested → ••••"));
        assert!(explanation.text.contains("plain → short"));

        let long = "x".repeat(80);
        editor.set_value(&json!([long]));
        let explanation = editor.explain();
        assert!(explanation.text.contains(&"x".repeat(60)));
        assert!(!explanation.text.contains(&"x".repeat(61)));

        editor.set_value(&json!([]));
        assert!(
            editor
                .explain()
                .text
                .ends_with("0 item(s) will be saved. Click Add item if you need a custom value.")
        );

        editor.set_value(&json!({"a": 1}));
        editor.set_row_value(0, "bad");
        editor.set_row_kind(0, "integer");
        let explanation = editor.explain();
        assert!(explanation.error);
        assert_eq!(
            explanation.text,
            "Check the row contents: Row 1: Enter a valid integer"
        );

        editor.set_value(&json!("scalar"));
        assert!(!editor.explain().visible);
    }

    #[test]
    fn indonesian_labels_and_hints() {
        let mut editor = ConfigValueState::new(true);
        assert_eq!(
            editor.kind_labels(),
            ["Daftar item", "Nama → pengganti / nilai"]
        );
        assert_eq!(
            editor.help_text(),
            "Daftar: satu item per baris. Pasangan: isi nama dan nilainya. Pakai bawaan jika tidak perlu diubah."
        );
        assert_eq!(editor.scalar_placeholder(), "Masukkan nilai");
        assert_eq!(editor.name_placeholder(), "Nama, mis. jpeg");
        assert_eq!(editor.boolean_model(), ["Aktif", "Nonaktif"]);
        assert_eq!(editor.value_placeholder(), "Isi satu item");
        assert_eq!(editor.scalar_placeholder(), "Masukkan nilai");
        assert!(!editor.scalar_visible());
        editor.select_kind(0);
        assert!(editor.table_visible());
        editor.configure(ConfigValueConfigure {
            allowed_types: vec!["list".to_owned()],
            string_items: true,
            item_choices: vec![json!("a")],
            hint: "Custom hint",
            example: Some(json!(["a"])),
            name_hint: "Nama unik",
            value_hint: "Nilai",
            allow_default_key: true,
        });
        assert_eq!(editor.kind_labels(), ["Daftar item"]);
        assert_eq!(editor.help_text(), "Custom hint");
        assert_eq!(editor.name_placeholder(), "Nama unik");
        assert!(editor.example_visible());
        assert!(!editor.kind_column_visible());
    }

    #[test]
    fn item_choices_fill_the_row_value_choices_in_list_mode() {
        let mut editor = state();
        editor.configure(ConfigValueConfigure {
            allowed_types: vec!["list".to_owned(), "object".to_owned()],
            string_items: false,
            item_choices: vec![json!("one"), json!(2)],
            hint: "",
            example: None,
            name_hint: "",
            value_hint: "",
            allow_default_key: false,
        });
        editor.set_value(&json!(["one"]));
        assert_eq!(editor.rows[0].choices, ["one", "2"]);
        editor.set_value(&json!({"a": "one"}));
        assert!(editor.rows[0].choices.is_empty());
    }

    #[test]
    fn rows_can_be_added_selected_and_removed() {
        let mut editor = state();
        editor.set_value(&json!(["a", "b"]));
        assert_eq!(editor.selected_row, 1);
        editor.select_row(0);
        editor.remove_row();
        assert_eq!(editor.rows.len(), 1);
        assert_eq!(editor.rows[0].value, "b");
        editor.remove_row();
        assert!(editor.rows.is_empty());
        assert_eq!(editor.selected_row, -1);
        editor.add_row("name", &json!(1));
        assert_eq!(editor.rows[0].kind, "integer");
        assert_eq!(editor.selected_row, 0);
    }

    #[test]
    fn row_names_update_sensitive_echo() {
        let mut editor = state();
        editor.add_row("plain", &json!("x"));
        assert!(!editor.rows[0].sensitive);
        editor.set_row_name(0, "api-key");
        assert!(editor.rows[0].sensitive);
        editor.set_row_name(0, "plain");
        assert!(!editor.rows[0].sensitive);
    }

    #[test]
    fn fill_example_replaces_the_value() {
        let mut editor = state();
        editor.example = Some(json!({"a": 1}));
        editor.fill_example();
        assert_eq!(editor.mode, "object");
        assert_eq!(editor.value(), Ok(json!({"a": 1})));
        editor.example = None;
        editor.fill_example();
        assert_eq!(editor.value(), Ok(json!({"a": 1})));
    }

    #[test]
    fn row_tuples_and_selection_bounds() {
        let mut editor = state();
        editor.set_value(&json!({"a": 1}));
        assert_eq!(
            editor.row_tuples(),
            vec![("a".to_owned(), "integer".to_owned(), "1".to_owned())]
        );
        assert_eq!(row_kind_index("boolean"), 1);
        assert_eq!(row_kind_index("unknown"), 0);
        assert_eq!(row_kind_labels(false).len(), ROW_KINDS.len());
        assert_eq!(row_kind_labels(true)[0], "Teks");
        editor.select_row(5);
        assert_eq!(editor.selected_row, -1);
        editor.select_row(0);
        assert_eq!(editor.selected_row, 0);
        editor.select_row(-3);
        assert_eq!(editor.selected_row, -1);
    }

    #[test]
    fn value_pairs_matches_the_python_dict_shape() {
        let mut editor = state();
        editor.set_value(&json!({"b": 2, "a": 1}));
        let pairs = editor.value_pairs();
        assert_eq!(pairs.keys().collect::<Vec<_>>(), ["a", "b"]);
        assert_eq!(pairs.get("a"), Some(&json!(1)));
        editor.set_value(&json!([1]));
        assert!(editor.value_pairs().is_empty());
    }
}
