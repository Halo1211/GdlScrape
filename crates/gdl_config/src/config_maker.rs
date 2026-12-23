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

/// Embedded gallery-dl configuration catalog.
pub const CONFIG_OPTIONS_ASSET: &str = include_str!("../assets/config-options.json");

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
    // At most one `>` segment: `[A-Za-z][A-Za-z0-9_-]*(?:>...)?`.
    match segments.next() {
        None => true,
        Some(second) => {
            !second.is_empty()
                && second
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphabetic())
                && second
                    .chars()
                    .skip(1)
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
                && segments.next().is_none()
        }
    }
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
    // Field name: everything up to `!`, `:` or `}`, like
    // `string.Formatter().parse`.
    loop {
        match chars.get(index) {
            None => return Err("expected '}' before end of string".to_string()),
            Some('}') => return Ok((index + 1, name, String::new(), None)),
            Some('!') | Some(':') => break,
            Some(c) => {
                name.push(*c);
                index += 1;
            }
        }
    }
    let mut conversion: Option<String> = None;
    if chars[index] == '!' {
        index += 1;
        // Exactly one character is the conversion specifier. `{name!}` uses
        // the closing brace as that character and then fails on the missing
        // field terminator, matching CPython.
        let Some(&conversion_char) = chars.get(index) else {
            return Err("end of string while looking for conversion specifier".to_string());
        };
        conversion = Some(conversion_char.to_string());
        index += 1;
        match chars.get(index) {
            None => return Err("unmatched '{' in format spec".to_string()),
            Some('}') => return Ok((index + 1, name, String::new(), conversion)),
            Some(':') => {}
            Some(_) => return Err("expected ':' after conversion specifier".to_string()),
        }
    }
    // `chars[index]` is `:`.
    index += 1;
    let mut spec = String::new();
    let mut depth = 0usize;
    loop {
        match chars.get(index) {
            None => return Err("expected '}' before end of string".to_string()),
            Some('{') => {
                depth += 1;
                spec.push('{');
                index += 1;
            }
            Some('}') => {
                if depth == 0 {
                    return Ok((index + 1, name, spec, conversion));
                }
                depth -= 1;
                spec.push('}');
                index += 1;
            }
            Some(c) => {
                spec.push(*c);
                index += 1;
            }
        }
    }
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
    /// Insertion-ordered like a Python dict, so the preview repr matches.
    Dict(Vec<(String, SampleValue)>),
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
    let user = vec![
        ("name".to_string(), SampleValue::Str("alice".to_string())),
        ("id".to_string(), SampleValue::Str("42".to_string())),
    ];
    values.insert("user".to_string(), SampleValue::Dict(user));
    values
}

fn valid_sample_field_name(candidate: &str) -> Option<(String, Option<String>)> {
    // Python: fullmatch(r"([a-z][a-z0-9_-]*)(?:\[([a-z][a-z0-9_-]*)\])?", candidate)
    let chars: Vec<char> = candidate.chars().collect();
    let is_name_char = |c: char| matches!(c, 'a'..='z' | '0'..='9' | '_' | '-');
    if !chars.first().is_some_and(|c| c.is_ascii_lowercase()) {
        return None;
    }
    let mut index = 1;
    while index < chars.len() && is_name_char(chars[index]) {
        index += 1;
    }
    let name: String = chars[..index].iter().collect();
    if index == chars.len() {
        return Some((name, None));
    }
    if chars[index] != '[' {
        return None;
    }
    let mut close = index + 1;
    if !chars.get(close).is_some_and(|c| c.is_ascii_lowercase()) {
        return None;
    }
    close += 1;
    while close < chars.len() && is_name_char(chars[close]) {
        close += 1;
    }
    if chars.get(close) != Some(&']') || close + 1 != chars.len() {
        return None;
    }
    let attr: String = chars[index + 1..close].iter().collect();
    Some((name, Some(attr)))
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
                Some(SampleValue::Dict(entries)) => entries
                    .iter()
                    .find(|(key, _)| *key == attr)
                    .map(|(_, item)| item.clone()),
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

/// A format spec accepted by [`is_basic_format_spec`].
struct SampleFormatSpec {
    align: Option<char>,
    zero: bool,
    width: Option<usize>,
    precision: Option<usize>,
    kind: Option<char>,
}

fn parse_sample_format_spec(spec: &str) -> SampleFormatSpec {
    let chars: Vec<char> = spec.chars().collect();
    let mut index = 0usize;
    let align = if chars.first().is_some_and(|c| matches!(c, '<' | '>' | '^')) {
        index += 1;
        Some(chars[0])
    } else {
        None
    };
    let zero = if chars.get(index) == Some(&'0') {
        index += 1;
        true
    } else {
        false
    };
    let mut width = 0usize;
    let mut has_width = false;
    while chars.get(index).is_some_and(char::is_ascii_digit) {
        width = width * 10 + (chars[index] as usize - '0' as usize);
        index += 1;
        has_width = true;
    }
    let precision = if chars.get(index) == Some(&'.') {
        index += 1;
        let mut precision = 0usize;
        while chars.get(index).is_some_and(char::is_ascii_digit) {
            precision = precision * 10 + (chars[index] as usize - '0' as usize);
            index += 1;
        }
        Some(precision)
    } else {
        None
    };
    let kind = chars.get(index).copied();
    SampleFormatSpec {
        align,
        zero,
        width: if has_width { Some(width) } else { None },
        precision,
        kind,
    }
}

fn pad_sample(text: &str, width: Option<usize>, align: char, fill: char) -> String {
    let Some(width) = width else {
        return text.to_string();
    };
    let length = text.chars().count();
    if width <= length {
        return text.to_string();
    }
    let padding = width - length;
    let fillers = |count: usize| -> String { std::iter::repeat_n(fill, count).collect() };
    match align {
        '<' => format!("{text}{}", fillers(padding)),
        '^' => {
            let left = padding / 2;
            format!("{}{text}{}", fillers(left), fillers(padding - left))
        }
        _ => format!("{}{text}", fillers(padding)),
    }
}

fn dict_repr(entries: &[(String, SampleValue)]) -> String {
    let items: Vec<String> = entries
        .iter()
        .map(|(key, value)| format!("'{key}': {}", value_repr(value)))
        .collect();
    format!("{{{}}}", items.join(", "))
}

fn value_repr(value: &SampleValue) -> String {
    match value {
        SampleValue::Str(text) => format!("'{text}'"),
        SampleValue::Int(number) => number.to_string(),
        SampleValue::Dict(entries) => dict_repr(entries),
    }
}

fn format_sample_value(value: &SampleValue, spec: &str) -> Result<String, String> {
    let parsed = parse_sample_format_spec(spec);
    let align = |default: char| parsed.align.unwrap_or(default);
    let fill = if parsed.zero { '0' } else { ' ' };
    match value {
        SampleValue::Dict(entries) => {
            // `dict.__format__` only supports an empty spec.
            if !spec.is_empty() {
                return Err("unsupported format string passed to dict.__format__".to_string());
            }
            Ok(dict_repr(entries))
        }
        SampleValue::Str(text) => {
            if matches!(parsed.kind, Some('d' | 'f')) {
                return Err(format!(
                    "Unknown format code '{}' for object of type 'str'",
                    parsed.kind.unwrap_or('s')
                ));
            }
            let mut text = text.clone();
            if let Some(precision) = parsed.precision {
                text = text.chars().take(precision).collect();
            }
            Ok(pad_sample(&text, parsed.width, align('<'), fill))
        }
        SampleValue::Int(number) => match parsed.kind {
            Some('s') => Err("Unknown format code 's' for object of type 'int'".to_string()),
            Some('f') => {
                let precision = parsed.precision.unwrap_or(6);
                let text = format!("{:.*}", precision, *number as f64);
                Ok(pad_sample(&text, parsed.width, align('>'), fill))
            }
            Some('d') => {
                if parsed.precision.is_some() {
                    return Err("Precision not allowed in integer format specifier".to_string());
                }
                Ok(pad_sample(
                    &number.to_string(),
                    parsed.width,
                    align('>'),
                    fill,
                ))
            }
            _ => {
                if parsed.precision.is_some() {
                    return Err("Precision not allowed in integer format specifier".to_string());
                }
                Ok(pad_sample(
                    &number.to_string(),
                    parsed.width,
                    align('>'),
                    fill,
                ))
            }
        },
    }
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
                if conversion.as_deref().is_some_and(|value| !value.is_empty()) {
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
                result.push_str(&format_sample_value(&selected, &spec)?);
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

/// Embedded snapshot of the `gallery_dl.extractor` registry
/// (`sites` = name -> base classes, `page_types` = site -> subcategories)
/// captured from gallery-dl v1.32.23.
pub const INSTALLED_EXTRACTORS_ASSET: &str = include_str!("installed-extractors-v1.32.23.json");

fn installed_extractors() -> Value {
    serde_json::from_str(INSTALLED_EXTRACTORS_ASSET).unwrap_or(Value::Null)
}

/// Mirrors `parts[1].strip("[]").lower().replace("-", "").removesuffix("extractor")`.
fn normalize_family(token: &str) -> String {
    let inner = token.trim_matches(|c| c == '[' || c == ']');
    let normalized = inner.to_ascii_lowercase().replace('-', "");
    normalized
        .strip_suffix("extractor")
        .unwrap_or(&normalized)
        .to_string()
}

/// Include named instances of shared extractors, such as Danbooru sites.
///
/// The Python version walks the installed `gallery_dl.extractor` registry; the
/// Rust version reads the embedded snapshot of that registry so both return the
/// same name -> family mapping.
pub fn installed_site_catalog() -> Map<String, Value> {
    installed_extractors()
        .get("sites")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

/// Page types for a site, from the embedded extractor registry snapshot.
pub fn installed_page_types(site: &str) -> Vec<String> {
    let types: BTreeSet<String> = installed_extractors()
        .get("page_types")
        .and_then(Value::as_object)
        .and_then(|sites| sites.get(site))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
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
    let mut root = Value::Object(data.clone());
    {
        let mut node = &mut root;
        for index in 0..path.len() - 1 {
            let container_is_list = matches!(path[index + 1], ConfigPathPart::Index(_));
            match &path[index] {
                ConfigPathPart::Key(key) => {
                    let Some(object) = node.as_object_mut() else {
                        return Err(format!("Cannot edit nested option under non-object {key}"));
                    };
                    if !object.contains_key(key) {
                        if remove {
                            return Ok(data.clone());
                        }
                        object.insert(
                            key.clone(),
                            if container_is_list {
                                Value::Array(Vec::new())
                            } else {
                                Value::Object(Map::new())
                            },
                        );
                    } else if key == "postprocessors" && container_is_list {
                        if let Some(existing) = object.get_mut(key) {
                            if matches!(existing, Value::Object(_) | Value::String(_)) {
                                let previous = existing.take();
                                *existing = Value::Array(vec![previous]);
                            }
                        }
                    }
                    node = match node.as_object_mut().and_then(|object| object.get_mut(key)) {
                        Some(child) => child,
                        None => {
                            return Err(format!(
                                "Cannot edit nested option under non-object {key}"
                            ));
                        }
                    };
                    if !node.is_object() && !node.is_array() {
                        return Err(format!("Cannot edit nested option under non-object {key}"));
                    }
                }
                ConfigPathPart::Index(index_value) => {
                    let Some(items) = node.as_array_mut() else {
                        return Err(format!(
                            "Cannot edit nested option under non-object {index_value}"
                        ));
                    };
                    let length = items.len();
                    if *index_value == length && !remove {
                        items.push(if container_is_list {
                            Value::Array(Vec::new())
                        } else {
                            Value::Object(Map::new())
                        });
                    }
                    if *index_value >= items.len() {
                        if remove {
                            return Ok(data.clone());
                        }
                        return Err("Choose an existing item or the next new item".to_string());
                    }
                    if items[*index_value].is_string()
                        && index > 0
                        && matches!(&path[index - 1], ConfigPathPart::Key(key) if key == "postprocessors")
                    {
                        if let Value::String(text) = items[*index_value].clone() {
                            let mut action = Map::new();
                            action.insert("type".to_string(), Value::String(text));
                            items[*index_value] = Value::Object(action);
                        }
                    }
                    node = &mut items[*index_value];
                    if !node.is_object() && !node.is_array() {
                        return Err(format!(
                            "Cannot edit nested option under non-object {index_value}"
                        ));
                    }
                }
            }
        }
        match &path[path.len() - 1] {
            ConfigPathPart::Key(key) => {
                let Some(object) = node.as_object_mut() else {
                    return Err(
                        "The selected path does not match this config's structure".to_string()
                    );
                };
                if remove {
                    object.remove(key);
                } else {
                    object.insert(key.clone(), value.cloned().unwrap_or(Value::Null));
                }
            }
            ConfigPathPart::Index(index_value) => {
                let Some(items) = node.as_array_mut() else {
                    return Err(
                        "The selected path does not match this config's structure".to_string()
                    );
                };
                let length = items.len();
                if remove {
                    if *index_value < length {
                        items.remove(*index_value);
                    }
                } else if *index_value == length {
                    items.push(value.cloned().unwrap_or(Value::Null));
                } else if *index_value < length {
                    items[*index_value] = value.cloned().unwrap_or(Value::Null);
                } else {
                    return Err("Choose an existing item or the next new item".to_string());
                }
            }
        }
    }
    match root {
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
    // Python sorts `set(original) | set(updated)`; insertion order is not enough.
    let keys: BTreeSet<&String> = original.keys().chain(updated.keys()).collect();
    for key in keys {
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn object(value: &Value) -> Map<String, Value> {
        value.as_object().cloned().expect("object")
    }

    fn path(parts: &[&str]) -> ConfigPath {
        parts
            .iter()
            .map(|part| match part.parse::<usize>() {
                Ok(index) => config_index(index),
                Err(_) => config_key(part),
            })
            .collect()
    }

    #[test]
    fn filename_example_formats_samples_like_python() {
        assert_eq!(
            filename_example("{title}/{num:>03}.{extension}", "pixiv").ok(),
            Some("Artwork/001.jpg".to_string())
        );
        assert_eq!(
            filename_example("{title:10.2s}|{num:05d}", "pixiv").ok(),
            Some("Ar        |00001".to_string())
        );
        assert_eq!(
            filename_example("{user[name]}-{missing|category}", "pixiv").ok(),
            Some("alice-pixiv".to_string())
        );
        assert!(filename_example("{filename!E}", "pixiv").is_err());
        assert!(filename_example("{filename:999999999s}", "pixiv").is_err());
        assert!(filename_example("{title:d}", "pixiv").is_err());
        assert!(filename_example("{user:>5}", "pixiv").is_err());
    }

    #[test]
    fn format_conversions_follow_python() {
        // Exactly one conversion character is allowed, then the field must
        // end (`string.Formatter().parse` semantics).
        assert!(parse_format("{filename!r}").is_ok());
        assert!(parse_format("{filename!r:>3}").is_ok());
        for invalid in ["{filename!}", "{filename!rs}", "{filename!r", "{filename!"] {
            assert!(parse_format(invalid).is_err(), "{invalid:?}");
        }
        // `!:` consumes the colon as the conversion, then an empty spec.
        let pieces = parse_format("{filename!:}").expect("colon conversion");
        assert!(matches!(
            &pieces[0],
            FormatPiece::Field { conversion, spec, .. }
                if conversion.as_deref() == Some(":") && spec.is_empty()
        ));
        // `{name!}}` takes the first closing brace as the conversion.
        let pieces = parse_format("{filename!}}").expect("brace conversion");
        assert!(matches!(
            &pieces[0],
            FormatPiece::Field { conversion, .. } if conversion.as_deref() == Some("}")
        ));
        // The preview rejects every conversion, valid or not.
        for pattern in ["{filename!}", "{filename!r}", "{filename!E}"] {
            assert!(filename_example(pattern, "pixiv").is_err(), "{pattern:?}");
        }
    }

    #[test]
    fn extractor_catalog_uses_the_installed_registry_snapshot() {
        let catalog = installed_site_catalog();
        assert!(
            catalog
                .get("hypnohub")
                .and_then(Value::as_array)
                .is_some_and(|families| families.iter().any(|item| item == "gelboorubase"))
        );
        assert!(installed_page_types("pixiv").contains(&"artworks".to_string()));
        assert!(installed_page_types("Pixiv").is_empty());
    }

    #[test]
    fn resolve_config_path_expands_families_and_wildcards() {
        assert_eq!(
            resolve_config_path("extractor.*.timeout", "", "", "", 0),
            Ok(path(&["extractor", "timeout"]))
        );
        assert_eq!(
            resolve_config_path("extractor.*.timeout", "twitter", "user", "", 0),
            Ok(path(&["extractor", "twitter", "user", "timeout"]))
        );
        assert_eq!(
            resolve_config_path("downloader.*.retries", "", "", "http", 0),
            Ok(path(&["downloader", "http", "retries"]))
        );
        assert!(resolve_config_path("extractor.*.timeout", "", "user", "", 0).is_err());
        assert!(
            resolve_config_path("extractor.[Danbooru].threshold", "imagefap", "", "", 0).is_err()
        );
        assert!(resolve_config_path("postprocessor.zip", "", "", "", 0).is_err());
    }

    #[test]
    fn validate_config_path_accepts_one_family_segment() {
        assert!(validate_config_path(&path(&["extractor", "imgur>posts", "0"])).is_ok());
        assert!(validate_config_path(&path(&["extractor", "imgur>posts"])).is_ok());
        assert!(validate_config_path(&path(&["a>b>c"])).is_err());
        assert!(validate_config_path(&ConfigPath::new()).is_err());
    }

    #[test]
    fn config_path_value_distinguishes_missing_from_null() {
        let data = object(&json!({"a": {"b": [10, null]}}));
        assert_eq!(
            config_path_value(&data, &path(&["a", "b", "0"]), Value::Null),
            (json!(10), true)
        );
        assert_eq!(
            config_path_value(&data, &path(&["a", "b", "1"]), Value::Null),
            (Value::Null, true)
        );
        assert_eq!(
            config_path_value(&data, &path(&["a", "b", "2"]), json!("d")),
            (json!("d"), false)
        );
    }

    #[test]
    fn edit_config_path_returns_the_root_and_preserves_peers() {
        let data = object(&json!({"extractor": {"postprocessors": [{"name": "metadata"}]}}));
        let edited = edit_config_path(
            &data,
            &path(&["extractor", "postprocessors", "1", "name"]),
            Some(&json!("zip")),
            false,
        )
        .expect("edit");
        assert_eq!(
            Value::Object(edited),
            json!({"extractor": {"postprocessors": [{"name": "metadata"}, {"name": "zip"}]}})
        );
        let converted = edit_config_path(
            &object(&json!({"extractor": {"postprocessors": "zip"}})),
            &path(&["extractor", "postprocessors", "0", "compression"]),
            Some(&json!("deflate")),
            false,
        )
        .expect("edit");
        assert_eq!(
            Value::Object(converted),
            json!({"extractor": {"postprocessors": [{"type": "zip", "compression": "deflate"}]}})
        );
        assert!(
            edit_config_path(
                &object(&json!({"output": "invalid"})),
                &path(&["output", "progress"]),
                Some(&json!(false)),
                false,
            )
            .is_err()
        );
    }

    #[test]
    fn config_changes_are_sorted_and_filename_rules_short_circuit() {
        let changes = config_changes(
            &object(&json!({"z": 1, "a": 2})),
            &object(&json!({"z": 2, "a": 3})),
            ConfigPath::new(),
        );
        assert_eq!(changes, vec![(path(&["a"]), false), (path(&["z"]), false)]);
        let reordered = config_changes(
            &object(&json!({"filename": {"x": 1, "y": 2}})),
            &object(&json!({"filename": {"y": 2, "x": 1}})),
            ConfigPath::new(),
        );
        assert_eq!(reordered, vec![(path(&["filename"]), false)]);
    }

    #[test]
    fn apply_config_delta_only_applies_gui_changes() {
        let original = object(&json!({"extractor": {"timeout": 30.5, "imported": true}}));
        let baseline = object(&json!({"extractor": {"timeout": 30, "input": false}}));
        let edited = object(&json!({"extractor": {"timeout": 45, "input": false}}));
        assert_eq!(
            Value::Object(apply_config_delta(&original, &baseline, &edited)),
            json!({"extractor": {"timeout": 45, "imported": true}})
        );
        assert_eq!(
            apply_config_delta(&Map::new(), &baseline, &baseline),
            Map::new()
        );
    }

    #[test]
    fn secret_detection_walks_containers() {
        assert!(contains_config_secrets(
            &json!({"nested": {"refresh-token": "x"}})
        ));
        assert!(contains_config_secrets(&json!([1, {"password": "x"}])));
        assert!(!contains_config_secrets(&json!({"title": "alice"})));
    }
}
