//! Catalog routing and configuration edits shared by the guided config maker.
//!
//! Port of `gallery_dl_app/config_maker.py`.
#![allow(
    clippy::collapsible_if,
    clippy::manual_map,
    clippy::needless_borrow,
    clippy::redundant_closure,
    clippy::unnecessary_map_or,
    clippy::vec_init_then_push
)]

use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

use gdl_core::is_sensitive_option_key;

/// Embedded copy of `gallery_dl_app/assets/config-options.json`.
pub const CONFIG_OPTIONS_ASSET: &str =
    include_str!("../../../../gallery_dl_app/assets/config-options.json");

/// A single component of a documented config path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfigPathPart {
    /// An object key, e.g. `"extractor"` or `"imgur>posts"`.
    Key(String),
    /// A list index, e.g. `0`.
    Index(usize),
}

/// A resolved config path, e.g. `("extractor", "pixiv", "postprocessors", 0)`.
pub type ConfigPath = Vec<ConfigPathPart>;

fn config_key(part: &str) -> ConfigPathPart {
    ConfigPathPart::Key(part.to_string())
}

fn config_index(index: usize) -> ConfigPathPart {
    ConfigPathPart::Index(index)
}

fn as_object(value: &Value) -> Option<&Map<String, Value>> {
    value.as_object()
}

fn is_object(value: &Value) -> bool {
    value.is_object()
}

fn json_kind(value: &Value) -> JsonKind {
    match value {
        Value::Null => JsonKind::Null,
        Value::Bool(_) => JsonKind::Bool,
        Value::Number(_) => JsonKind::Number,
        Value::String(_) => JsonKind::String,
        Value::Array(_) => JsonKind::Array,
        Value::Object(_) => JsonKind::Object,
    }
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum JsonKind {
    Null,
    Bool,
    Number,
    String,
    Array,
    Object,
}

fn key_order(map: &Map<String, Value>) -> Vec<&String> {
    map.keys().collect()
}

/// Keys of the given maps, without duplicates, in first-seen order.
fn ordered_keys<'a>(maps: &[&'a Map<String, Value>]) -> Vec<&'a String> {
    let mut seen: BTreeSet<&String> = BTreeSet::new();
    let mut keys = Vec::new();
    for map in maps {
        for key in map.keys() {
            if seen.insert(key) {
                keys.push(key);
            }
        }
    }
    keys
}

fn valid_config_key(part: &str) -> bool {
    let mut segments = part.split('>');
    let first = match segments.next() {
        Some(segment) => segment,
        None => return false,
    };
    if first.is_empty()
        || !first
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic())
    {
        return false;
    }
    if !first
        .chars()
        .skip(1)
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return false;
    }
    for segment in segments {
        if segment.is_empty()
            || !segment
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic())
        {
            return false;
        }
        if !segment
            .chars()
            .skip(1)
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return false;
        }
    }
    true
}

/// Validate a resolved config path the same way the Python helper does.
pub fn validate_config_path(path: &ConfigPath) -> Result<(), String> {
    if path.is_empty() {
        return Err("Choose a concrete documented JSON path".to_string());
    }
    for part in path {
        match part {
            ConfigPathPart::Index(_) => {}
            ConfigPathPart::Key(key) => {
                if !valid_config_key(&key) {
                    return Err("Choose a concrete documented JSON path".to_string());
                }
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// filename_example
// ---------------------------------------------------------------------------

enum FormatPiece {
    Literal(String),
    Field {
        name: String,
        spec: String,
        conversion: Option<String>,
    },
}

fn parse_format_field(
    chars: &[char],
    start: usize,
) -> Result<(usize, String, String, Option<String>), String> {
    let mut index = start;
    let mut name = String::new();
    let mut spec = String::new();
    let mut conversion: Option<String> = None;
    loop {
        if index >= chars.len() {
            return Err("expected '}' before end of string".to_string());
        }
        match chars[index] {
            '}' => {
                index += 1;
                return Ok((index, name, spec, conversion));
            }
            '!' => break,
            ':' => break,
            c => {
                name.push(c);
                index += 1;
            }
        }
    }
    if index < chars.len() && chars[index] == '!' {
        index += 1;
        let mut text = String::new();
        loop {
            if index >= chars.len() {
                return Err("end of string while looking for conversion specifier".to_string());
            }
            match chars[index] {
                ':' => break,
                '}' => {
                    index += 1;
                    return Ok((index, name, spec, Some(text)));
                }
                c => {
                    text.push(c);
                    index += 1;
                }
            }
        }
        conversion = Some(text);
    }
    if index < chars.len() && chars[index] == ':' {
        index += 1;
        let mut spec_text = String::new();
        let mut depth = 0usize;
        loop {
            if index >= chars.len() {
                return Err("expected '}' before end of string".to_string());
            }
            match chars[index] {
                '{' => {
                    depth += 1;
                    spec_text.push('{');
                    index += 1;
                }
                '}' => {
                    if depth == 0 {
                        index += 1;
                        break;
                    }
                    depth -= 1;
                    spec_text.push('}');
                    index += 1;
                }
                c => {
                    spec_text.push(c);
                    index += 1;
                }
            }
        }
        spec = spec_text;
    }
    Ok((index, name, spec, conversion))
}

fn parse_format(pattern: &str) -> Result<Vec<FormatPiece>, String> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut pieces = Vec::new();
    let mut literal = String::new();
    let mut index = 0usize;
    while index < chars.len() {
        match chars[index] {
            '{' => {
                if index + 1 < chars.len() && chars[index + 1] == '{' {
                    literal.push('{');
                    index += 2;
                } else {
                    if index + 1 >= chars.len() {
                        return Err("Single '{' encountered in format string".to_string());
                    }
                    let (next, name, spec, conversion) = parse_format_field(&chars, index + 1)?;
                    if !literal.is_empty() {
                        pieces.push(FormatPiece::Literal(std::mem::take(&mut literal)));
                    }
                    pieces.push(FormatPiece::Field {
                        name,
                        spec,
                        conversion,
                    });
                    index = next;
                }
            }
            '}' => {
                if index + 1 < chars.len() && chars[index + 1] == '}' {
                    literal.push('}');
                    index += 2;
                } else {
                    return Err("Single '}' encountered in format string".to_string());
                }
            }
            c => {
                literal.push(c);
                index += 1;
            }
        }
    }
    if !literal.is_empty() {
        pieces.push(FormatPiece::Literal(literal));
    }
    Ok(pieces)
}

#[derive(Clone)]
enum SampleValue {
    Str(String),
    Int(i64),
    Dict(BTreeMap<String, SampleValue>),
}

fn sample_values(site: &str) -> BTreeMap<String, SampleValue> {
    let mut values = BTreeMap::new();
    values.insert("category".to_string(), SampleValue::Str(site.to_string()));
    values.insert(
        "subcategory".to_string(),
        SampleValue::Str("post".to_string()),
    );
    values.insert(
        "filename".to_string(),
        SampleValue::Str("photo".to_string()),
    );
    values.insert("id".to_string(), SampleValue::Str("12345".to_string()));
    values.insert("title".to_string(), SampleValue::Str("Artwork".to_string()));
    values.insert("num".to_string(), SampleValue::Int(1));
    values.insert("extension".to_string(), SampleValue::Str("jpg".to_string()));
    let mut user = BTreeMap::new();
    user.insert("name".to_string(), SampleValue::Str("alice".to_string()));
    user.insert("id".to_string(), SampleValue::Str("42".to_string()));
    values.insert("user".to_string(), SampleValue::Dict(user));
    values
}

fn valid_sample_field_name(candidate: &str) -> Option<(String, Option<String>)> {
    let bytes = candidate.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_lowercase() {
        return None;
    }
    let mut index = 1;
    while index < bytes.len()
        && (bytes[index].is_ascii_lowercase()
            || bytes[index].is_ascii_digit()
            || bytes[index] == b'_'
            || bytes[index] == b'-')
    {
        index += 1;
    }
    let name = &candidate[..index];
    if name.is_empty() || !name.chars().next().is_some_and(|c| c.is_ascii_lowercase()) {
        return None;
    }
    if !name
        .chars()
        .skip(1)
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
    {
        return None;
    }
    if index == bytes.len() {
        return Some((name.to_string(), None));
    }
    if bytes[index] != b'[' {
        return None;
    }
    let close = candidate[index..].find(']')?;
    let attr = &candidate[index + 1..close];
    if attr.is_empty() || !attr.chars().next().is_some_and(|c| c.is_ascii_lowercase()) {
        return None;
    }
    if !attr
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
    {
        return None;
    }
    if close + 1 != candidate.len() {
        return None;
    }
    Some((name.to_string(), Some(attr.to_string())))
}

fn resolve_sample_field(
    name: &str,
    values: &BTreeMap<String, SampleValue>,
) -> Result<SampleValue, String> {
    let mut selected: Option<SampleValue> = None;
    for candidate in name.split('|') {
        let (key, attr) = match valid_sample_field_name(candidate) {
            Some(found) => found,
            None => {
                return Err(
                    "This advanced pattern needs real download metadata for a preview".to_string(),
                );
            }
        };
        let mut value = match values.get(&key) {
            Some(found) => Some(found.clone()),
            None => None,
        };
        if let Some(attr) = attr {
            value = match value {
                Some(SampleValue::Dict(dict)) => match dict.get(&attr) {
                    Some(found) => Some(found.clone()),
                    None => None,
                },
                _ => None,
            };
        }
        if value.is_some() {
            selected = value;
            break;
        }
    }
    match selected {
        Some(found) => Ok(found),
        None => Err(format!("Sample data has no field named {name}")),
    }
}

fn is_basic_format_spec(spec: &str) -> bool {
    let chars: Vec<char> = spec.chars().collect();
    let mut index = 0usize;
    if index < chars.len() && matches!(chars[index], '<' | '>' | '^') {
        index += 1;
    }
    if index < chars.len() && chars[index] == '0' {
        index += 1;
    }
    let digits_start = index;
    while index < chars.len() && chars[index].is_ascii_digit() {
        index += 1;
    }
    if index - digits_start > 3 {
        return false;
    }
    if index < chars.len() && chars[index] == '.' {
        index += 1;
        let frac_start = index;
        while index < chars.len() && chars[index].is_ascii_digit() {
            index += 1;
        }
        if index == frac_start || index - frac_start > 2 {
            return false;
        }
    }
    if index < chars.len() && matches!(chars[index], 's' | 'd' | 'f') {
        index += 1;
    }
    index == chars.len()
}

/// Pad a sample value according to the (already validated) format spec.
fn pad_sample(text: &str, spec: &str) -> String {
    let mut width = 0usize;
    let mut zero = false;
    let mut index = 0usize;
    if index < spec.chars().count() {
        // Only alignment and zero flags matter for the preview samples.
    }
    let chars: Vec<char> = spec.chars().collect();
    index = 0;
    if index < chars.len() && matches!(chars[index], '<' | '>' | '^') {
        index += 1;
    }
    if index < chars.len() && chars[index] == '0' {
        zero = true;
        index += 1;
    }
    while index < chars.len() && chars[index].is_ascii_digit() {
        width = width * 10 + (chars[index] as usize - '0' as usize);
        index += 1;
    }
    if width <= text.chars().count() {
        return text.to_string();
    }
    let padding = width - text.chars().count();
    let mut out = String::new();
    for _ in 0..padding {
        out.push(if zero { '0' } else { ' ' });
    }
    out.push_str(text);
    out
}

fn format_sample_value(value: &SampleValue, spec: &str) -> String {
    let text = match value {
        SampleValue::Str(text) => text.clone(),
        SampleValue::Int(number) => number.to_string(),
        SampleValue::Dict(_) => return "dict".to_string(),
    };
    pad_sample(&text, spec)
}

/// Preview basic filename tokens with sample metadata, without evaluation.
pub fn filename_example(pattern: &str, site: &str) -> Result<String, String> {
    let pieces = parse_format(pattern)?;
    let values = sample_values(site);
    let mut result = String::new();
    for piece in pieces {
        match piece {
            FormatPiece::Literal(text) => result.push_str(&text),
            FormatPiece::Field {
                name,
                spec,
                conversion,
            } => {
                if conversion.is_some() {
                    return Err(
                        "This advanced pattern needs real download metadata for a preview"
                            .to_string(),
                    );
                }
                if !is_basic_format_spec(&spec) {
                    return Err(
                        "This advanced pattern needs real download metadata for a preview"
                            .to_string(),
                    );
                }
                let selected = resolve_sample_field(&name, &values)?;
                result.push_str(&format_sample_value(&selected, &spec));
            }
        }
    }
    Ok(result)
}

// ---------------------------------------------------------------------------
// contains_config_secrets
// ---------------------------------------------------------------------------

/// Report whether a config value contains a secret key or a nested secret.
pub fn contains_config_secrets(value: &Value) -> bool {
    match value {
        Value::Object(map) => map
            .iter()
            .any(|(key, item)| is_sensitive_option_key(key) || contains_config_secrets(item)),
        Value::Array(items) => items.iter().any(|item| contains_config_secrets(item)),
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// installed_site_catalog and installed_page_types
// ---------------------------------------------------------------------------

/// Site names that the options asset does not mention but the guided URL
/// recipes do (kept in sync with `gdl_links::URL_RECIPE_MODES`).
const EXTRA_SITE_NAMES: &[&str] = &[
    "hypnohub",
    "rule34",
    "safebooru",
    "tbib",
    "xbooru",
    "paheal",
    "e926",
    "e6ai",
    "booru",
];

fn normalize_family(token: &str) -> String {
    let inner = token.trim_matches(|c| c == '[' || c == ']');
    inner.to_ascii_lowercase().replace('-', "")
}

fn documented_paths() -> Vec<String> {
    let mut paths = Vec::new();
    if let Ok(document) = serde_json::from_str::<Value>(CONFIG_OPTIONS_ASSET) {
        if let Some(options) = document.get("options").and_then(Value::as_array) {
            for option in options {
                if let Some(path) = option.get("path").and_then(Value::as_str) {
                    paths.push(path.to_string());
                }
            }
        }
    }
    paths
}

/// Include named instances of shared extractors, such as Danbooru sites.
///
/// The Python version reads the installed `gallery_dl.extractor` registry.
/// The Rust version derives the same name -> family mapping from the embedded
/// options asset, so every documented name maps to itself.
pub fn installed_site_catalog() -> Map<String, Value> {
    let mut names: BTreeSet<String> = BTreeSet::new();
    for path in documented_paths() {
        for token in path.split('.') {
            if token.starts_with('[') {
                let family = normalize_family(token);
                if !family.is_empty() {
                    names.insert(family);
                }
            } else if valid_config_key(token) || token == "*" {
                if !token.is_empty() {
                    names.insert(token.to_string());
                }
            }
        }
    }
    for name in EXTRA_SITE_NAMES {
        names.insert((*name).to_string());
    }
    let mut catalog = Map::new();
    for name in names {
        let family = Value::String(name.clone());
        catalog.insert(name, Value::Array(vec![family]));
    }
    catalog
}

/// Page types for a site, derived from the options asset paths.
pub fn installed_page_types(site: &str) -> Vec<String> {
    let mut types: BTreeSet<String> = BTreeSet::new();
    for path in documented_paths() {
        let parts: Vec<&str> = path.split('.').collect();
        if parts.len() >= 3
            && parts[0] == "extractor"
            && parts[1] == site
            && valid_config_key(parts[2])
        {
            types.insert(parts[2].to_string());
        }
    }
    types.into_iter().collect()
}

// ---------------------------------------------------------------------------
// resolve_config_path, config_path_value, edit_config_path
// ---------------------------------------------------------------------------

/// Resolve manual placeholders into the real dictionary/list location.
pub fn resolve_config_path(
    raw: &str,
    site: &str,
    subcategory: &str,
    downloader: &str,
    postprocessor_index: usize,
) -> Result<ConfigPath, String> {
    let mut parts: Vec<String> = raw.split('.').map(|part| part.to_string()).collect();
    if parts[0] == "postprocessor" {
        if parts.len() != 3 {
            return Err("Choose a documented postprocessor field".to_string());
        }
        let mut path = Vec::new();
        path.push(config_key("extractor"));
        if !site.is_empty() {
            path.push(config_key(site));
        }
        path.push(config_key("postprocessors"));
        path.push(config_index(postprocessor_index));
        path.push(config_key(&parts[2]));
        return Ok(path);
    }
    if parts.len() > 1 && parts[1].starts_with('[') {
        if site.is_empty() {
            return Err("Choose the website that should use this setting".to_string());
        }
        let family = normalize_family(&parts[1]);
        let catalog = installed_site_catalog();
        let belongs = catalog
            .get(site)
            .and_then(|value| value.as_array())
            .map(|items| {
                items
                    .iter()
                    .any(|item| item.as_str() == Some(family.as_str()))
            })
            .unwrap_or(false);
        if !belongs {
            return Err(format!("{site} does not belong to the {} family", parts[1]));
        }
        parts[1] = site.to_string();
    } else if parts.len() > 1 && parts[1] == "*" {
        if !subcategory.is_empty() && parts[0] == "extractor" && site.is_empty() {
            return Err("Choose a website before a page type".to_string());
        }
        let target = if parts[0] == "extractor" {
            site
        } else {
            downloader
        };
        if target.is_empty() {
            parts.remove(1);
        } else {
            parts[1] = target.to_string();
        }
        if !subcategory.is_empty() && parts[0] == "extractor" {
            let insert_at = if site.is_empty() { 1 } else { 2 };
            parts.insert(insert_at, subcategory.to_string());
        }
    }
    let path = parts
        .into_iter()
        .map(|part| config_key(&part))
        .collect::<ConfigPath>();
    validate_config_path(&path)?;
    Ok(path)
}

/// Look up a value at a resolved config path.
pub fn config_path_value(
    data: &Map<String, Value>,
    path: &ConfigPath,
    default: Value,
) -> (Value, bool) {
    let root = Value::Object(data.clone());
    let mut node: Option<&Value> = Some(&root);
    for part in path {
        let current = match node {
            Some(value) => value,
            None => return (default, false),
        };
        match part {
            ConfigPathPart::Key(key) => {
                node = current.as_object().and_then(|map| map.get(key));
            }
            ConfigPathPart::Index(index) => {
                node = current.as_array().and_then(|items| items.get(*index));
            }
        }
    }
    match node {
        Some(value) => (value.clone(), true),
        None => (default, false),
    }
}

/// Preserve peers and safely append a new postprocessor object when needed.
pub fn edit_config_path(
    data: &Map<String, Value>,
    path: &ConfigPath,
    value: Option<&Value>,
    remove: bool,
) -> Result<Map<String, Value>, String> {
    validate_config_path(path)?;
    let mut node = Value::Object(data.clone());
    let mut abort = false;
    for index in 0..path.len() - 1 {
        let part = path[index].clone();
        let next_part = path[index + 1].clone();
        let container_is_list = matches!(next_part, ConfigPathPart::Index(_));
        match &part {
            ConfigPathPart::Key(key) => {
                if !node.is_object() {
                    return Err(format!("Cannot edit nested option under non-object {key}"));
                }
                if !node.as_object().map_or(false, |obj| obj.contains_key(key)) {
                    if remove {
                        abort = true;
                        break;
                    }
                    if let Some(obj) = node.as_object_mut() {
                        obj.insert(
                            key.clone(),
                            if container_is_list {
                                Value::Array(Vec::new())
                            } else {
                                Value::Object(Map::new())
                            },
                        );
                    }
                } else if key == "postprocessors" && container_is_list {
                    if let Some(obj) = node.as_object_mut() {
                        if let Some(existing) = obj.get(key).cloned() {
                            if matches!(existing, Value::Object(_) | Value::String(_)) {
                                obj.insert(key.clone(), Value::Array(vec![existing]));
                            }
                        }
                    }
                }
                node = match node.as_object().and_then(|obj| obj.get(key.as_str())) {
                    Some(child) => child.clone(),
                    None => break,
                };
                if !node.is_object() && !node.is_array() {
                    return Err(format!("Cannot edit nested option under non-object {key}"));
                }
            }
            ConfigPathPart::Index(index_value) => {
                if !node.is_array() {
                    return Err(format!(
                        "Cannot edit nested option under non-object {index_value}"
                    ));
                }
                let length = node.as_array().map_or(0, |items| items.len());
                if *index_value > length || (*index_value == length && remove) {
                    if remove {
                        abort = true;
                        break;
                    }
                    return Err("Choose an existing item or the next new item".to_string());
                }
                if *index_value == length {
                    if let Some(items) = node.as_array_mut() {
                        items.push(if container_is_list {
                            Value::Array(Vec::new())
                        } else {
                            Value::Object(Map::new())
                        });
                    }
                }
                if matches!(node[*index_value], Value::String(_))
                    && index > 0
                    && matches!(&path[index - 1], ConfigPathPart::Key(key) if key == "postprocessors")
                {
                    if let Value::String(text) = node[*index_value].clone() {
                        if let Some(obj) = node[*index_value].as_object_mut() {
                            obj.insert("type".to_string(), Value::String(text));
                        }
                    }
                }
                node = node[*index_value].clone();
                if !node.is_object() && !node.is_array() {
                    return Err(format!(
                        "Cannot edit nested option under non-object {index_value}"
                    ));
                }
            }
        }
    }
    if abort {
        return Ok(data.clone());
    }
    let key = path[path.len() - 1].clone();
    match &key {
        ConfigPathPart::Key(key) => {
            if !node.is_object() {
                return Err("The selected path does not match this config's structure".to_string());
            }
            if remove {
                if let Some(obj) = node.as_object_mut() {
                    obj.remove(key);
                }
            } else if let Some(obj) = node.as_object_mut() {
                obj.insert(key.clone(), value.cloned().unwrap_or(Value::Null));
            }
        }
        ConfigPathPart::Index(index_value) => {
            if !node.is_array() {
                return Err("The selected path does not match this config's structure".to_string());
            }
            let length = node.as_array().map_or(0, |items| items.len());
            if remove {
                if *index_value < length {
                    if let Some(items) = node.as_array_mut() {
                        items.remove(*index_value);
                    }
                }
            } else if *index_value == length {
                if let Some(items) = node.as_array_mut() {
                    items.push(value.cloned().unwrap_or(Value::Null));
                }
            } else if *index_value < length {
                if let Some(items) = node.as_array_mut() {
                    if let Some(slot) = items.get_mut(*index_value) {
                        *slot = value.cloned().unwrap_or(Value::Null);
                    }
                }
            } else {
                return Err("Choose an existing item or the next new item".to_string());
            }
        }
    }
    match node {
        Value::Object(map) => Ok(map),
        _ => Err("The selected path does not match this config's structure".to_string()),
    }
}

// ---------------------------------------------------------------------------
// config_changes and apply_config_delta
// ---------------------------------------------------------------------------

/// Describe changed paths without exposing their values or login secrets.
pub fn config_changes(
    original: &Map<String, Value>,
    updated: &Map<String, Value>,
    prefix: ConfigPath,
) -> Vec<(ConfigPath, bool)> {
    if let Some(ConfigPathPart::Key(key)) = prefix.last() {
        if (key == "directory" || key == "filename") && key_order(original) != key_order(updated) {
            return vec![(prefix, false)];
        }
    }
    let mut changes = Vec::new();
    for key in ordered_keys(&[original, updated]) {
        let mut path = prefix.clone();
        path.push(ConfigPathPart::Key(key.clone()));
        if !updated.contains_key(key) {
            changes.push((path, true));
        } else if !original.contains_key(key) {
            match updated.get(key) {
                Some(Value::Object(value)) if !value.is_empty() => {
                    let empty = Map::new();
                    changes.extend(config_changes(&empty, value, path));
                }
                _ => changes.push((path, false)),
            }
        } else if let (Some(before), Some(after)) = (original.get(key), updated.get(key)) {
            if is_object(before) && is_object(after) {
                if let (Some(before), Some(after)) = (before.as_object(), after.as_object()) {
                    changes.extend(config_changes(before, after, path));
                }
            } else if json_kind(before) != json_kind(after) || before != after {
                changes.push((path, false));
            }
        }
    }
    changes
}

/// Apply only GUI changes, keeping imported values that controls normalize.
pub fn apply_config_delta(
    original: &Map<String, Value>,
    baseline: &Map<String, Value>,
    edited: &Map<String, Value>,
) -> Map<String, Value> {
    let mut result = original.clone();
    for key in ordered_keys(&[baseline, edited]) {
        if !edited.contains_key(key) {
            result.remove(key);
            continue;
        }
        if !baseline.contains_key(key) {
            result.insert(key.clone(), edited[key].clone());
            continue;
        }
        let base = match baseline.get(key) {
            Some(value) => value,
            None => continue,
        };
        let edit = match edited.get(key) {
            Some(value) => value,
            None => continue,
        };
        if let (Some(base), Some(edit)) = (base.as_object(), edit.as_object()) {
            let mut prefix = ConfigPath::new();
            prefix.push(config_key(key));
            if config_changes(base, edit, prefix.clone()).is_empty() {
                continue;
            }
            if (key == "directory" || key == "filename") && key_order(base) != key_order(edit) {
                result.insert(key.clone(), Value::Object(edit.clone()));
                continue;
            }
            let previous = original.get(key).cloned().unwrap_or(Value::Null);
            let base_for_delta = match as_object(&previous) {
                Some(map) => map.clone(),
                None => Map::new(),
            };
            let nested = apply_config_delta(&base_for_delta, base, edit);
            let nested_value = Value::Object(nested.clone());
            if nested_value != previous {
                result.insert(key.clone(), Value::Object(nested.clone()));
            } else if let (Some(before), Some(nested_map)) = (as_object(&previous), Some(&nested)) {
                if !config_changes(before, nested_map, prefix).is_empty() {
                    result.insert(key.clone(), Value::Object(nested));
                }
            }
        } else if json_kind(base) != json_kind(edit) || base != edit {
            result.insert(key.clone(), edit.clone());
        }
    }
    result
}
