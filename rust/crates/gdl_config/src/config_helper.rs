//! Read-only structural config checks. Filters are never evaluated and actions
//! are never run.
#![allow(clippy::collapsible_if, clippy::cloned_ref_to_slice_refs)]

use serde_json::{Map, Value};

use gdl_core::validate_finite_numbers;

use crate::postprocessor_config::{postprocessor_options, resolved_postprocessor_action};

const ROOT_OPTIONS: &[&str] = &[
    "filename",
    "directory",
    "archive",
    "cookies",
    "file-filter",
    "postprocessors",
    "sleep-request",
    "timeout",
    "retries",
];
const FILTERS: &[&str] = &[
    "file-filter",
    "image-filter",
    "video-filter",
    "post-filter",
    "skip-filter",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigAdvice {
    pub path: String,
    /// English, then Indonesian.
    pub message: (String, String),
}

/// Parse config JSON, rejecting repeated non-comment keys and non-finite values.
pub fn parse_config_json(text: &str) -> Result<Map<String, Value>, String> {
    let mut deserializer = serde_json::Deserializer::from_str(text);
    let value = UniqueKeySeed.deserialize(&mut deserializer).map_err(|error| {
        let message = error.to_string();
        if message.contains("duplicate setting key") {
            "Duplicate settings keys in JSON. Merge repeated sections before importing or saving.".to_string()
        } else {
            message
        }
    })?;
    deserializer.end().map_err(|error| error.to_string())?;
    validate_finite_numbers(&value)?;
    value
        .as_object()
        .cloned()
        .ok_or_else(|| "Config root must be a JSON object.".to_string())
}

use serde::de::{DeserializeSeed, MapAccess, SeqAccess, Visitor};
use std::fmt;

struct UniqueKeySeed;
impl<'de> DeserializeSeed<'de> for UniqueKeySeed {
    type Value = Value;
    fn deserialize<D: serde::Deserializer<'de>>(self, deserializer: D) -> Result<Value, D::Error> {
        deserializer.deserialize_any(ValueVisitor)
    }
}
struct ValueVisitor;
impl<'de> Visitor<'de> for ValueVisitor {
    type Value = Value;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("JSON value")
    }
    fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<Value, E> {
        Ok(Value::Bool(v))
    }
    fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Value, E> {
        Ok(Value::from(v))
    }
    fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Value, E> {
        Ok(Value::from(v))
    }
    fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Value, E> {
        serde_json::Number::from_f64(v)
            .map(Value::Number)
            .ok_or_else(|| E::custom("non-finite number"))
    }
    fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Value, E> {
        Ok(Value::String(v.to_string()))
    }
    fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Value, E> {
        Ok(Value::String(v))
    }
    fn visit_unit<E: serde::de::Error>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_none<E: serde::de::Error>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let mut values = Vec::new();
        while let Some(value) = seq.next_element_seed(UniqueKeySeed)? {
            values.push(value);
        }
        Ok(Value::Array(values))
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut values = Map::new();
        while let Some((key, value)) = map.next_entry::<String, ValueSeed>()? {
            if values.contains_key(&key) && !key.starts_with('#') {
                return Err(serde::de::Error::custom("duplicate setting key"));
            }
            values.insert(key, value.0);
        }
        Ok(Value::Object(values))
    }
}
struct ValueSeed(Value);
impl<'de> serde::Deserialize<'de> for ValueSeed {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        UniqueKeySeed.deserialize(d).map(ValueSeed)
    }
}

fn add(advice: &mut Vec<ConfigAdvice>, path: impl Into<String>, en: &str, id: &str) {
    advice.push(ConfigAdvice {
        path: path.into(),
        message: (en.to_string(), id.to_string()),
    });
}

fn check_filter(value: Option<&Value>, path: &str, advice: &mut Vec<ConfigAdvice>) {
    let Some(value) = value else { return };
    if value.is_null() || value == "" || value.as_array().is_some_and(Vec::is_empty) {
        return;
    }
    let valid = if let Some(items) = value.as_array() {
        items.iter().all(Value::is_string)
    } else if let Some(text) = value.as_str() {
        balanced_expression(text)
    } else {
        false
    };
    if !valid {
        add(
            advice,
            path,
            "The filter has invalid expression syntax. Correct it in File types, After downloading or All Settings.",
            "Sintaks ekspresi filter tidak valid. Perbaiki melalui Jenis file, Setelah mengunduh atau Semua pengaturan.",
        );
    }
}

fn balanced_expression(text: &str) -> bool {
    let mut stack = Vec::new();
    let mut quote = None;
    let mut escaped = false;
    for ch in text.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && quote.is_some() {
            escaped = true;
            continue;
        }
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
            continue;
        }
        if ch == '\'' || ch == '"' {
            quote = Some(ch);
        } else if matches!(ch, '(' | '[' | '{') {
            stack.push(ch);
        } else if matches!(ch, ')' | ']' | '}') {
            let expected = match ch {
                ')' => '(',
                ']' => '[',
                _ => '{',
            };
            if stack.pop() != Some(expected) {
                return false;
            }
        }
    }
    quote.is_none() && stack.is_empty()
}

fn executable_available(name: &str) -> bool {
    let paths = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&paths).any(|dir| {
        let path = dir.join(name);
        path.is_file()
            || (cfg!(windows)
                && ["exe", "cmd", "bat"]
                    .iter()
                    .any(|ext| dir.join(format!("{name}.{ext}")).is_file()))
    })
}

fn inspect_block(
    data: &Map<String, Value>,
    block: &Map<String, Value>,
    path: &str,
    scopes: &[Map<String, Value>],
    inherited: bool,
    dependencies: Option<&Map<String, Value>>,
    advice: &mut Vec<ConfigAdvice>,
) {
    let mut scopes = scopes.to_vec();
    scopes.push(block.clone());
    let enabled = data
        .get("postprocess")
        .and_then(Value::as_bool)
        .or_else(|| block.get("postprocess").and_then(Value::as_bool))
        .unwrap_or(inherited);
    if block
        .get("postprocessor-options")
        .is_some_and(|v| !v.is_null() && !v.is_object())
    {
        add(
            advice,
            format!("{path}.postprocessor-options"),
            "Additional action options must be a JSON object, or null to stop inheritance.",
            "Opsi tambahan tindakan harus berupa object JSON, atau null untuk menghentikan pewarisan.",
        );
    }
    if let Some(value) = block.get("postprocessors") {
        inspect_actions(
            data,
            value,
            &format!("{path}.postprocessors"),
            &scopes,
            enabled,
            dependencies,
            advice,
        );
    }
    if block.get("archive") == Some(&Value::String(String::new())) {
        add(
            advice,
            format!("{path}.archive"),
            "Choose a download-history file, or remove this empty setting to inherit defaults.",
            "Pilih file riwayat unduhan, atau hapus pengaturan kosong untuk memakai bawaan.",
        );
    }
    for key in FILTERS {
        check_filter(block.get(*key), &format!("{path}.{key}"), advice);
    }
    for (key, value) in block {
        if let Some(child) = value.as_object() {
            if ![
                "keywords",
                "keywords-eval",
                "metadata",
                "directory",
                "filename",
                "cookies",
                "headers",
                "path-restrict",
                "extension-map",
                "postprocessor-options",
            ]
            .contains(&key.as_str())
            {
                inspect_block(
                    data,
                    child,
                    &format!("{path}.{key}"),
                    &scopes,
                    enabled,
                    dependencies,
                    advice,
                );
            }
        }
    }
}

fn inspect_actions(
    data: &Map<String, Value>,
    value: &Value,
    path: &str,
    scopes: &[Map<String, Value>],
    enabled: bool,
    dependencies: Option<&Map<String, Value>>,
    advice: &mut Vec<ConfigAdvice>,
) {
    if value.is_null() {
        return;
    }
    let actions: Vec<&Value> = value
        .as_array()
        .map(|v| v.iter().collect())
        .unwrap_or_else(|| vec![value]);
    for (index, action) in actions.iter().enumerate() {
        let location = format!("{path}[{index}]");
        let overrides = postprocessor_options(data, scopes);
        let options = resolved_postprocessor_action(data, action, Some(&overrides));
        let Some(name) = options.get("name").and_then(Value::as_str) else {
            add(
                advice,
                &location,
                "Choose an action or a named preset in After downloading.",
                "Pilih tindakan atau preset bernama melalui Setelah mengunduh.",
            );
            continue;
        };
        check_filter(options.get("filter"), &format!("{location}.filter"), advice);
        if ![
            "metadata",
            "ugoira",
            "zip",
            "exec",
            "compare",
            "mtime",
            "ugoira-mp4",
            "ugoira-webm",
            "ugoira-gif",
            "ugoira-webp",
            "ugoira-avif",
            "ugoira-jxl",
            "ugoira-mkv",
        ]
        .contains(&name)
        {
            add(
                advice,
                &location,
                "The action or named preset is not defined. Check its spelling and the postprocessor section.",
                "Tindakan atau preset bernama belum didefinisikan. Periksa ejaan dan bagian postprocessor.",
            );
        }
        if name == "ugoira" && enabled {
            if let Some(deps) = dependencies {
                let mode = options
                    .get("mode")
                    .or_else(|| options.get("ffmpeg-demuxer"))
                    .and_then(Value::as_str);
                let wants_mkv = mode == Some("mkvmerge")
                    || ((mode.is_none() || mode == Some("auto"))
                        && matches!(
                            options.get("extension").and_then(Value::as_str),
                            None | Some("webm") | Some("mkv")
                        )
                        && (options.get("mkvmerge-location").is_some()
                            || deps
                                .get("mkvmerge")
                                .and_then(Value::as_bool)
                                .unwrap_or(false)));
                let tool = if wants_mkv { "mkvmerge" } else { "FFmpeg" };
                let key = if wants_mkv {
                    "mkvmerge-location"
                } else {
                    "ffmpeg-location"
                };
                let mut available = deps.get(tool).and_then(Value::as_bool).unwrap_or(false);
                if let Some(location) = options
                    .get(key)
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    available = executable_available(location);
                }
                if mode != Some("archive") && !available {
                    let en = format!(
                        "{tool} is missing for animation conversion. Install it, or keep original animation files."
                    );
                    let id = format!(
                        "{tool} belum ada untuk konversi animasi. Pasang tool tersebut, atau simpan animasi asli."
                    );
                    add(advice, &location, &en, &id);
                }
            }
        }
        if name == "zip"
            && enabled
            && !options
                .get("keep-files")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        {
            add(
                advice,
                &location,
                "This archive action removes original media. Enable Keep original files if you need both copies.",
                "Tindakan arsip ini menghapus media asli. Aktifkan Simpan file asli jika memerlukan kedua salinan.",
            );
        }
    }
}

/// Report actionable structural mistakes without exposing config values.
pub fn inspect_config(
    data: &Map<String, Value>,
    dependencies: Option<&Map<String, Value>>,
) -> Vec<ConfigAdvice> {
    let mut advice = Vec::new();
    for key in [
        "extractor",
        "downloader",
        "output",
        "postprocessor",
        "cache",
    ] {
        if data.get(key).is_some_and(|v| !v.is_object()) {
            add(
                &mut advice,
                key,
                "This section must be a JSON object. Open All gallery-dl settings to correct it.",
                "Bagian ini harus berupa object JSON. Perbaiki melalui Semua pengaturan gallery-dl.",
            );
        }
    }
    let shared = data
        .get("extractor")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for key in ROOT_OPTIONS {
        if data.contains_key(*key) {
            add(
                &mut advice,
                *key,
                "A root-level option overrides website settings. Move it into extractor for shared defaults, or into a website block.",
                "Opsi pada akar config mengalahkan pengaturan situs. Pindahkan ke extractor untuk default bersama, atau ke blok situs.",
            );
        }
    }
    inspect_block(
        data,
        &shared,
        "extractor",
        &[],
        true,
        dependencies,
        &mut advice,
    );
    if data
        .get("postprocessor-options")
        .is_some_and(|v| !v.is_null() && !v.is_object())
    {
        add(
            &mut advice,
            "postprocessor-options",
            "Additional action options must be a JSON object, or null to stop inheritance.",
            "Opsi tambahan tindakan harus berupa object JSON, atau null untuk menghentikan pewarisan.",
        );
    }
    if let Some(actions) = data.get("postprocessors") {
        inspect_actions(
            data,
            actions,
            "postprocessors",
            &[shared.clone()],
            data.get("postprocess")
                .and_then(Value::as_bool)
                .or_else(|| shared.get("postprocess").and_then(Value::as_bool))
                .unwrap_or(true),
            dependencies,
            &mut advice,
        );
    }
    advice
}

/// Format structural advice in the selected language.
pub fn config_helper_text(
    data: &Map<String, Value>,
    indonesian: bool,
    dependencies: Option<&Map<String, Value>>,
) -> String {
    let advice = inspect_config(data, dependencies);
    if advice.is_empty() {
        return if indonesian {
            "Tidak ditemukan masalah pada pemeriksaan struktur dan tindakan. Uji akses situs melalui Hanya simulasi; login, jaringan, dan field metadata belum diverifikasi.".to_string()
        } else {
            "No problems found in the structure and action checks. Test website access with Simulate only; login, network access and metadata fields have not been verified.".to_string()
        };
    }
    let title = if indonesian {
        format!("{} hal perlu ditinjau:", advice.len())
    } else {
        format!("{} item(s) to review:", advice.len())
    };
    let body = advice
        .iter()
        .map(|item| {
            format!(
                "{}\n{}",
                item.path,
                if indonesian {
                    &item.message.1
                } else {
                    &item.message.0
                }
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    format!("{title}\n\n{body}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parsing_rejects_duplicate_keys_and_non_object_roots() {
        assert!(parse_config_json(r#"{"x":1,"x":2}"#).is_err());
        assert!(parse_config_json("[]").is_err());
        assert_eq!(
            parse_config_json(r#"{"x":1}"#).ok(),
            Some(json!({"x":1}).as_object().cloned().unwrap_or_default())
        );
    }

    #[test]
    fn helper_inspection_formats_advice_without_values() {
        let data = json!({"filename":"secret", "extractor":{"postprocessors":[{"name":"zip"}]}});
        let object = data.as_object().cloned().unwrap_or_default();
        let advice = inspect_config(&object, None);
        assert!(advice.iter().any(|item| item.path == "filename"));
        let text = config_helper_text(&object, false, None);
        assert!(text.contains("item(s) to review"));
        assert!(!text.contains("secret"));
    }

    #[test]
    fn balanced_filter_detects_unclosed_and_accepts_basic_expression() {
        assert!(balanced_expression("x and (y or z)"));
        assert!(!balanced_expression("x and (y"));
    }
}
