//! Non-GUI job and configuration composition logic.
use gdl_config::config_maker::CONFIG_OPTIONS_ASSET;
use serde_json::{Map, Number, Value, json};
const CURATED_OPTIONS_ASSET: &str = include_str!("config-option-defaults.json");

#[derive(Clone, Debug, PartialEq)]
pub struct ComposerState {
    pub urls: Vec<String>,
    pub apply_to_config: bool,
    pub use_active_config: bool,
    pub destination: String,
    pub exact_destination: bool,
    pub directory: Vec<String>,
    pub filename: String,
    pub cookies_browser: String,
    pub cookies_profile: String,
    pub cookies_domain: String,
    pub cookies_file: String,
    pub cookies_update: bool,
    pub auth_category: String,
    pub username: String,
    pub secret_key: String,
    pub secret_value: String,
    pub extra_auth_key: String,
    pub extra_auth_value: String,
    pub archive_enabled: bool,
    pub archive_path: String,
    pub retries: i64,
    pub timeout: i64,
    pub sleep_request: String,
    pub sleep_429: String,
    pub file_range: String,
    pub date_after: String,
    pub date_before: String,
    pub filter_expr: String,
    pub proxy: String,
    pub user_agent: String,
    pub mode: String,
    pub metadata_json: bool,
    pub info_json: bool,
    pub archive_format: String,
    pub windows_filenames: bool,
    pub no_input: bool,
    pub extra_args: String,
}
impl Default for ComposerState {
    fn default() -> Self {
        Self {
            urls: Vec::new(),
            apply_to_config: false,
            use_active_config: true,
            destination: String::new(),
            exact_destination: false,
            directory: Vec::new(),
            filename: String::new(),
            cookies_browser: "none".into(),
            cookies_profile: String::new(),
            cookies_domain: String::new(),
            cookies_file: String::new(),
            cookies_update: true,
            auth_category: String::new(),
            username: String::new(),
            secret_key: String::new(),
            secret_value: String::new(),
            extra_auth_key: String::new(),
            extra_auth_value: String::new(),
            archive_enabled: false,
            archive_path: String::new(),
            retries: 0,
            timeout: 0,
            sleep_request: String::new(),
            sleep_429: String::new(),
            file_range: String::new(),
            date_after: String::new(),
            date_before: String::new(),
            filter_expr: String::new(),
            proxy: String::new(),
            user_agent: String::new(),
            mode: "download".into(),
            metadata_json: false,
            info_json: false,
            archive_format: "none".into(),
            windows_filenames: false,
            no_input: true,
            extra_args: String::new(),
        }
    }
}
pub const OAUTH_SITE_CHOICES: &[&str] = &[
    "pixiv",
    "deviantart",
    "flickr",
    "reddit",
    "smugmug",
    "tumblr",
    "mastodon",
];

#[derive(Clone, Debug, PartialEq)]
pub struct ConfigOptionSpec {
    pub key: String,
    pub value_type: String,
    pub default: Value,
    pub group: String,
    pub description: String,
    pub choices: Vec<Value>,
    pub sensitive: bool,
    pub scope: String,
    pub allowed_types: Vec<String>,
    pub string_items: bool,
    pub example: String,
    pub choice_help: std::collections::BTreeMap<String, String>,
    pub suggestions: Vec<Value>,
}

pub fn documented_config_options() -> Vec<Value> {
    serde_json::from_str::<Value>(CONFIG_OPTIONS_ASSET)
        .ok()
        .and_then(|value| value.get("options").and_then(Value::as_array).cloned())
        .unwrap_or_default()
}

pub fn config_catalog_version() -> String {
    serde_json::from_str::<Value>(CONFIG_OPTIONS_ASSET)
        .ok()
        .and_then(|value| {
            value
                .get("version")
                .and_then(Value::as_str)
                .map(|s| s.trim_start_matches('v').to_owned())
        })
        .unwrap_or_else(|| "unknown".into())
}

pub fn option_value_type(key: &str, default: &Value) -> &'static str {
    if default.is_boolean() {
        "boolean"
    } else if default.as_i64().is_some() {
        "integer"
    } else if default.as_f64().is_some() {
        "number"
    } else if default.is_array()
        || default.is_object()
        || [
            "include",
            "files",
            "formats",
            "format",
            "retry-codes",
            "postprocessors",
        ]
        .contains(&key)
    {
        "json"
    } else {
        "text"
    }
}
pub fn _option_value_type(key: &str, default: &Value) -> &'static str {
    option_value_type(key, default)
}

pub fn runtime_site_options(_category: &str) -> Vec<(String, Value)> {
    Vec::new()
}
pub fn _runtime_site_options(category: &str) -> Vec<(String, Value)> {
    runtime_site_options(category)
}

pub fn config_option_definitions(category: &str) -> Vec<ConfigOptionSpec> {
    let site = category.trim().to_lowercase();
    let mut specs = std::collections::BTreeMap::<String, ConfigOptionSpec>::new();
    let curated = serde_json::from_str::<Value>(CURATED_OPTIONS_ASSET).unwrap_or(Value::Null);
    if let Some(general) = curated.get("general").and_then(Value::as_object) {
        for (key, entry) in general {
            let default = entry.get("default").cloned().unwrap_or(Value::Null);
            specs.insert(
                key.clone(),
                ConfigOptionSpec {
                    key: key.clone(),
                    value_type: option_value_type(key, &default).into(),
                    default,
                    group: entry
                        .get("group")
                        .and_then(Value::as_str)
                        .unwrap_or("Documented")
                        .into(),
                    description: entry
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or(key)
                        .into(),
                    choices: Vec::new(),
                    sensitive: gdl_core::is_sensitive_option_key(key),
                    scope: "general".into(),
                    allowed_types: Vec::new(),
                    string_items: false,
                    example: String::new(),
                    choice_help: std::collections::BTreeMap::new(),
                    suggestions: Vec::new(),
                },
            );
        }
    }
    for entry in documented_config_options() {
        let path = entry.get("path").and_then(Value::as_str).unwrap_or("");
        let parts: Vec<_> = path.split('.').collect();
        if parts.len() < 3 || parts[0] != "extractor" {
            continue;
        }
        let scope = if parts[1] == "*" { "general" } else { "site" };
        if parts[1] != "*" && parts[1] != site {
            continue;
        }
        let key = parts[2..].join(".");
        if !simple_option_key(&key) || (parts[1] == "*" && specs.contains_key(&key)) {
            continue;
        }
        let default = entry.get("default").cloned().unwrap_or(Value::Null);
        specs.insert(
            key.clone(),
            ConfigOptionSpec {
                key: key.clone(),
                value_type: entry
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or_else(|| option_value_type(&key, &default))
                    .into(),
                default,
                group: "Documented".into(),
                description: entry
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or(path)
                    .into(),
                choices: entry
                    .get("choices")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default(),
                sensitive: gdl_core::is_sensitive_option_key(&key),
                scope: scope.into(),
                allowed_types: entry
                    .get("allowed_types")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default(),
                string_items: entry
                    .get("string_items")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                example: entry
                    .get("example")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .into(),
                choice_help: entry
                    .get("choice_help")
                    .and_then(Value::as_object)
                    .map(|values| {
                        values
                            .iter()
                            .filter_map(|(key, value)| {
                                value.as_str().map(|value| (key.clone(), value.to_owned()))
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
                suggestions: entry
                    .get("suggestions")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default(),
            },
        );
    }
    if let Some(site_options) = curated
        .get("sites")
        .and_then(|sites| sites.get(&site))
        .and_then(Value::as_object)
    {
        for (key, entry) in site_options {
            let default = entry.get("default").cloned().unwrap_or(Value::Null);
            specs.insert(
                key.clone(),
                ConfigOptionSpec {
                    key: key.clone(),
                    value_type: option_value_type(key, &default).into(),
                    default,
                    group: entry
                        .get("group")
                        .and_then(Value::as_str)
                        .unwrap_or("Documented")
                        .into(),
                    description: entry
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or(key)
                        .into(),
                    choices: entry
                        .get("choices")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default(),
                    sensitive: gdl_core::is_sensitive_option_key(key),
                    scope: "site".into(),
                    allowed_types: Vec::new(),
                    string_items: false,
                    example: String::new(),
                    choice_help: std::collections::BTreeMap::new(),
                    suggestions: Vec::new(),
                },
            );
        }
    }
    for entry in documented_config_options() {
        let path = entry.get("path").and_then(Value::as_str).unwrap_or("");
        let parts: Vec<_> = path.split('.').collect();
        if parts.len() != 3 || parts[0] != "extractor" || !(parts[1] == "*" || parts[1] == site) {
            continue;
        }
        let Some(spec) = specs.get_mut(parts[2]) else {
            continue;
        };
        spec.allowed_types = entry
            .get("allowed_types")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        spec.string_items = entry
            .get("string_items")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        spec.example = entry
            .get("example")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        if let Some(choices) = entry.get("choices").and_then(Value::as_array) {
            spec.choices = choices.clone();
        }
        spec.choice_help = entry
            .get("choice_help")
            .and_then(Value::as_object)
            .map(|values| {
                values
                    .iter()
                    .filter_map(|(key, value)| {
                        value.as_str().map(|value| (key.clone(), value.to_owned()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        spec.suggestions = entry
            .get("suggestions")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if parts[2] == "extension-map"
            && let Some(default) = entry.get("default")
        {
            spec.default = default.clone();
        }
    }
    specs.into_values().collect()
}

fn simple_option_key(key: &str) -> bool {
    let mut chars = key.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

pub fn _merge_dict(base: &Value, update: &Value) -> Value {
    merge_dict(base, update)
}

pub fn read_json_config(path: Option<&str>, required: bool) -> (Value, Option<String>) {
    let Some(path) = path.filter(|path| !path.is_empty()) else {
        return (json!({}), None);
    };
    let path = gdl_core::safe_expand_path(path);
    if !path.exists() {
        return (
            json!({}),
            if required {
                Some("The selected config file no longer exists.".into())
            } else {
                None
            },
        );
    }
    if !path.is_file() {
        return (json!({}), Some("Config path is not a file.".into()));
    }
    let result = gdl_core::read_text_safely(&path).and_then(|text| {
        gdl_config::parse_config_json(&text)
            .map(Value::Object)
            .map_err(|error| composer_config_error(&text, error))
    });
    match result {
        Ok(value) => (value, None),
        Err(error) => (json!({}), Some(error)),
    }
}

fn composer_config_error(text: &str, error: String) -> String {
    if error.starts_with("Duplicate settings keys")
        || error.starts_with("Config root")
        || error.starts_with("Numeric values")
    {
        return error;
    }
    match serde_json::from_str::<Value>(text) {
        Err(parse_error) => {
            let rendered = parse_error.to_string();
            let message = rendered
                .rsplit_once(" at line ")
                .map_or(rendered.as_str(), |(message, _)| message);
            format!(
                "Invalid JSON at line {}, column {}: {message}. Check commas between items and double quotes around names.",
                parse_error.line(),
                parse_error.column()
            )
        }
        Ok(_) => error,
    }
}
pub fn _read_json_config(path: Option<&str>, required: bool) -> (Value, Option<String>) {
    read_json_config(path, required)
}

pub fn build_composer_argv(s: &ComposerState, url: &str) -> Vec<String> {
    build_composer_argv_with_config(s, url, None)
}

pub fn build_composer_argv_with_config(
    s: &ComposerState,
    url: &str,
    config_path: Option<&str>,
) -> Vec<String> {
    let mut p = vec!["gallery-dl".to_string()];
    let active = config_path.map(gdl_core::safe_expand_path);
    if s.use_active_config {
        if let Some(path) = active.filter(|path| path.is_file()) {
            p.extend(["--config".into(), path.to_string_lossy().into_owned()]);
        }
    } else {
        p.push("--config-ignore".into());
    }
    let add = |p: &mut Vec<String>, flag: &str, value: &str| {
        if !value.trim().is_empty() {
            p.extend([flag.into(), value.trim().into()]);
        }
    };
    if !s.apply_to_config {
        if !s.destination.is_empty() {
            p.extend([
                if s.exact_destination { "-D" } else { "-d" }.into(),
                s.destination.clone(),
            ]);
        }
        if !s.directory.is_empty() && !s.exact_destination {
            p.extend([
                "-o".into(),
                format!(
                    "directory={}",
                    serde_json::to_string(&s.directory).unwrap_or_else(|_| "[]".into())
                ),
            ]);
        }
        add(&mut p, "-f", &s.filename);
        if !s.cookies_file.is_empty() {
            p.extend(["-C".into(), s.cookies_file.clone()]);
        } else if !s.cookies_browser.is_empty() && s.cookies_browser != "none" {
            let mut browser = s.cookies_browser.clone();
            if !s.cookies_domain.is_empty() {
                browser.push('/');
                browser.push_str(&s.cookies_domain);
            }
            if !s.cookies_profile.is_empty() {
                browser.push(':');
                browser.push_str(&s.cookies_profile);
            }
            p.extend(["--cookies-from-browser".into(), browser]);
        }
        if (!s.cookies_file.is_empty() || s.cookies_browser != "none") && !s.cookies_update {
            p.extend(["-o".into(), "cookies-update=false".into()]);
        }
        if s.archive_enabled {
            add(&mut p, "--download-archive", &s.archive_path);
        }
        if s.retries > 0 {
            p.extend(["-R".into(), s.retries.to_string()]);
        }
        if s.timeout > 0 {
            p.extend(["--http-timeout".into(), s.timeout.to_string()]);
        }
        add(&mut p, "--sleep-request", &s.sleep_request);
        if !s.sleep_429.is_empty() {
            p.extend(["-o".into(), format!("sleep-429={}", s.sleep_429)]);
        }
        add(&mut p, "--proxy", &s.proxy);
        add(&mut p, "--user-agent", &s.user_agent);
        if s.windows_filenames {
            p.extend([
                "-o".into(),
                "path-restrict=windows".into(),
                "-o".into(),
                "path-strip=windows".into(),
            ]);
        }
    }
    add(&mut p, "--range", &s.file_range);
    if !s.date_after.is_empty() {
        p.extend(["-o".into(), format!("date-min={}", s.date_after)]);
    }
    if !s.date_before.is_empty() {
        p.extend(["-o".into(), format!("date-max={}", s.date_before)]);
    }
    add(&mut p, "--filter", &s.filter_expr);
    if let Some(flag) = match s.mode.as_str() {
        "simulate" => Some("-s"),
        "urls" => Some("-g"),
        "json" => Some("-j"),
        "keywords" => Some("-K"),
        "extractor" => Some("-E"),
        _ => None,
    } {
        p.push(flag.into());
    }
    if s.metadata_json {
        p.push("--write-metadata".into());
    }
    if s.info_json {
        p.push("--write-info-json".into());
    }
    match s.archive_format.as_str() {
        "zip" => p.push("--zip".into()),
        "cbz" => p.push("--cbz".into()),
        _ => (),
    }
    if s.no_input {
        p.push("--no-input".into());
    }
    p.extend(gdl_core::split_command(s.extra_args.trim()));
    if !url.trim().is_empty() {
        p.push(url.trim().into());
    }
    p
}

fn sensitive(key: &str) -> bool {
    gdl_core::is_sensitive_option_key(key)
}

pub fn _add_value(parts: &mut Vec<String>, flag: &str, value: &str) {
    let value = value.trim();
    if !value.is_empty() {
        parts.extend([flag.to_owned(), value.to_owned()]);
    }
}
pub fn config_example_value(example: &str) -> Option<Value> {
    for (index, _) in example
        .char_indices()
        .filter(|(_, c)| *c == '[' || *c == '{')
    {
        let mut stream = serde_json::Deserializer::from_str(&example[index..]).into_iter::<Value>();
        if let Some(Ok(value)) = stream.next()
            && (value.is_array() || value.is_object())
        {
            return Some(value);
        }
    }
    None
}

pub fn composer_oauth_target(site: &str, instance: &str) -> Result<String, String> {
    let s = site.trim().to_lowercase();
    let _guidance = gdl_logic::oauth_flow_guidance(&s);
    if !OAUTH_SITE_CHOICES.contains(&s.as_str()) {
        return Err("Choose a supported OAuth site from the list".into());
    }
    if s != "mastodon" {
        return Ok(format!("oauth:{s}"));
    }
    let host = instance.trim();
    let bad = || "Enter a valid Mastodon instance hostname or URL".to_string();
    if host.is_empty() {
        return Err("Enter the Mastodon instance hostname or URL".into());
    }
    if host.chars().any(char::is_whitespace) {
        return Err(bad());
    }
    let (is_url, authority) = if let Some((scheme, rest)) = host.split_once("://") {
        if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
            return Err(bad());
        }
        (true, rest)
    } else {
        (false, host)
    };
    let authority = if is_url {
        authority.strip_suffix('/').unwrap_or(authority)
    } else {
        authority
    };
    if authority.contains('/')
        || authority.contains('@')
        || authority.contains('?')
        || authority.contains('#')
    {
        return Err(bad());
    }
    let hostname = match authority.rsplit_once(':') {
        Some((name, port)) => {
            if port.is_empty() || !port.chars().all(|c| c.is_ascii_digit()) {
                return Err(bad());
            }
            let parsed = port.parse::<u32>().map_err(|_| bad())?;
            if !(1..=65535).contains(&parsed) {
                return Err(bad());
            }
            name
        }
        None => authority,
    };
    let hostname = hostname.trim_end_matches('.');
    let ascii_hostname = idna::domain_to_ascii(hostname).map_err(|_| bad())?;
    if ascii_hostname.is_empty()
        || !ascii_hostname.contains('.')
        || ascii_hostname.split('.').any(|l| {
            l.is_empty()
                || l.len() > 63
                || l.starts_with('-')
                || l.ends_with('-')
                || !l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
    {
        return Err(bad());
    }
    Ok(format!("oauth:mastodon:{host}"))
}
pub fn parse_typed_config_value(text: &str, kind: &str) -> Result<Value, String> {
    if kind.trim().is_empty() {
        return Ok(Value::String(text.to_owned()));
    }
    match kind.trim().to_lowercase().as_str() {
        "text" => Ok(Value::String(text.into())),
        "boolean" => match text.trim().to_lowercase().as_str() {
            "true" | "1" | "yes" | "on" => Ok(Value::Bool(true)),
            "false" | "0" | "no" | "off" => Ok(Value::Bool(false)),
            _ => Err("Boolean value must be true or false".into()),
        },
        "integer" => {
            let value = text.trim();
            let digits = value
                .strip_prefix('-')
                .or_else(|| value.strip_prefix('+'))
                .unwrap_or(value);
            if digits.is_empty()
                || digits.starts_with('_')
                || digits.ends_with('_')
                || digits.contains("__")
            {
                return Err("Enter a valid integer".into());
            }
            let normalized = value.replace('_', "");
            let normalized = normalized.strip_prefix('+').unwrap_or(&normalized);
            normalized
                .parse::<Number>()
                .map(Value::Number)
                .map_err(|_| "Enter a valid integer".into())
        }
        "number" => normalize_python_float(text.trim())
            .unwrap_or_else(|| text.trim().to_owned())
            .parse::<f64>()
            .ok()
            .and_then(Number::from_f64)
            .map(Value::Number)
            .ok_or_else(|| "Enter a valid number".into()),
        "null" => Ok(Value::Null),
        "json" => {
            serde_json::from_str(text).map_err(|_| "Enter valid JSON for a list or object".into())
        }
        _ => Err(format!("Unsupported value type: {kind}")),
    }
}

fn normalize_python_float(text: &str) -> Option<String> {
    let chars: Vec<char> = text.chars().collect();
    for (index, ch) in chars.iter().enumerate() {
        if *ch == '_'
            && !(index > 0
                && index + 1 < chars.len()
                && chars[index - 1].is_ascii_digit()
                && chars[index + 1].is_ascii_digit())
        {
            return None;
        }
    }
    Some(text.replace('_', ""))
}
pub fn site_archive_options(
    path: &str,
    duplicates: bool,
    archive_format: &str,
) -> Result<Value, String> {
    let p = path.trim();
    if p.is_empty() {
        return Err("Choose an archive SQLite database path".into());
    }
    let mut m = Map::new();
    m.insert("archive".into(), json!(p));
    m.insert("duplicates".into(), json!(duplicates));
    let f = archive_format.trim().replace("\\_", "_");
    if !f.is_empty() {
        m.insert("archive-format".into(), json!(f));
    }
    Ok(Value::Object(m))
}
pub fn reddit_site_options(client_id: &str, user_agent: &str) -> Value {
    let mut m = Map::new();
    for (k, v) in [("client-id", client_id), ("user-agent-oauth", user_agent)] {
        if !v.trim().is_empty() {
            m.insert(k.into(), json!(v.trim()));
        }
    }
    Value::Object(m)
}
pub fn pixiv_site_options(
    include: &[String],
    metadata: bool,
    metadata_bookmark: bool,
    captions: bool,
    comments: bool,
    tags: &str,
    ugoira: &str,
) -> Result<Value, String> {
    let allowed = [
        "artworks",
        "avatar",
        "background",
        "favorite",
        "novel-user",
        "novel-bookmark",
        "sketch",
    ];
    let mut selected = Vec::new();
    for x in include {
        let v = x.trim().to_lowercase();
        if !v.is_empty() && !selected.contains(&v) {
            if !allowed.contains(&v.as_str()) {
                return Err(format!("Unsupported Pixiv include value: {v}"));
            }
            selected.push(v)
        }
    }
    let u = match ugoira.trim().to_lowercase().as_str() {
        "true" | "yes" | "on" => json!(true),
        "false" | "no" | "off" => json!(false),
        "original" => json!("original"),
        _ => return Err("Ugoira must be enabled, disabled, or original".into()),
    };
    if !["japanese", "translated", "original"].contains(&tags) {
        return Err("Pixiv tags must be japanese, translated, or original".into());
    }
    Ok(
        json!({"metadata":metadata,"metadata-bookmark":metadata_bookmark,"captions":captions,"comments":comments,"tags":tags,"ugoira":u,"include":selected}),
    )
}
pub fn pixiv_novel_options(
    embeds: bool,
    covers: bool,
    full_series: bool,
    metadata: bool,
    metadata_bookmark: bool,
    comments: bool,
    tags: &str,
) -> Result<Value, String> {
    if !["japanese", "translated", "original"].contains(&tags) {
        return Err("Pixiv novel tags must be japanese, translated, or original".into());
    }
    Ok(
        json!({"embeds":embeds,"covers":covers,"full-series":full_series,"metadata":metadata,"metadata-bookmark":metadata_bookmark,"comments":comments,"tags":tags}),
    )
}
pub fn redact_auth_config(data: &Value, extra_keys: &[String]) -> Value {
    match data {
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, v)| {
                    let n = k.trim().to_lowercase();
                    let x = if n == "cookies" && v.is_object() {
                        json!("<hidden cookie values>")
                    } else if sensitive(&n)
                        || extra_keys.iter().any(|x| x.trim().eq_ignore_ascii_case(k))
                    {
                        json!("<hidden>")
                    } else {
                        redact_auth_config(v, extra_keys)
                    };
                    (k.clone(), x)
                })
                .collect(),
        ),
        Value::Array(a) => Value::Array(
            a.iter()
                .map(|v| redact_auth_config(v, extra_keys))
                .collect(),
        ),
        _ => data.clone(),
    }
}
pub fn apply_config_editor_drafts(
    data: &Value,
    general: &Map<String, Value>,
    sites: &Map<String, Value>,
    general_removals: &[String],
) -> Value {
    let mut out = data.as_object().cloned().unwrap_or_default();
    let mut ex = out
        .remove("extractor")
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    for k in general_removals {
        ex.remove(k);
    }
    for (k, v) in general {
        ex.insert(k.clone(), v.clone());
    }
    for (cat, block) in sites {
        let mut b = ex
            .remove(cat)
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        if let Some(o) = block.as_object() {
            b.extend(o.clone());
        }
        if !b.is_empty() {
            ex.insert(cat.clone(), Value::Object(b));
        }
    }
    out.insert("extractor".into(), Value::Object(ex));
    Value::Object(out)
}

pub fn apply_config_editor_drafts_full(
    data: &Value,
    general: &Map<String, Value>,
    sites: &Map<String, Value>,
    general_removals: &[String],
    site_removals: &Map<String, Value>,
) -> Value {
    let mut base = data.clone();
    if let Some(ex) = base.get_mut("extractor").and_then(Value::as_object_mut) {
        for (category, keys) in site_removals {
            if let Some(block) = ex.get_mut(category).and_then(Value::as_object_mut) {
                for key in keys
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    block.remove(key);
                }
                if block.is_empty() {
                    ex.remove(category);
                }
            }
        }
    }
    apply_config_editor_drafts(&base, general, sites, general_removals)
}

pub fn apply_config_path_drafts(
    data: &Value,
    overrides: &[(gdl_config::ConfigPath, Value)],
    removals: &[gdl_config::ConfigPath],
) -> Result<Value, String> {
    let mut out = data.as_object().cloned().unwrap_or_default();
    for path in removals {
        out = gdl_config::edit_config_path(&out, path, None, true)?;
    }
    for (path, value) in overrides {
        out = gdl_config::edit_config_path(&out, path, Some(value), false)?;
    }
    Ok(Value::Object(out))
}

fn merge_dict(base: &Value, update: &Value) -> Value {
    let (Some(base), Some(update)) = (base.as_object(), update.as_object()) else {
        return update.clone();
    };
    let mut result = base.clone();
    for (key, value) in update {
        if value.is_object() && result.get(key).is_some_and(Value::is_object) {
            let merged = merge_dict(&result[key], value);
            result.insert(key.clone(), merged);
        } else {
            result.insert(key.clone(), value.clone());
        }
    }
    Value::Object(result)
}

pub fn build_composer_config(
    state: &ComposerState,
    site_blocks: Option<&Value>,
    existing: Option<&Value>,
) -> Value {
    let mut root = existing
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut ex = existing
        .and_then(|v| v.get("extractor"))
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for key in [
        "base-directory",
        "directory",
        "filename",
        "archive",
        "archive-pragma",
        "retries",
        "timeout",
        "sleep-request",
        "sleep-429",
        "proxy",
        "user-agent",
        "path-restrict",
        "path-replace",
        "path-strip",
    ] {
        ex.remove(key);
    }
    if !state.destination.is_empty() {
        ex.insert("base-directory".into(), json!(state.destination));
    }
    if state.exact_destination {
        ex.insert("directory".into(), json!([]));
    } else if !state.directory.is_empty() {
        ex.insert("directory".into(), json!(state.directory));
    }
    if !state.filename.is_empty() {
        ex.insert("filename".into(), json!(state.filename));
    }
    let mut auth = Map::new();
    if !state.cookies_file.is_empty() {
        auth.insert("cookies".into(), json!(state.cookies_file));
        auth.insert("cookies-update".into(), json!(state.cookies_update));
    } else if !state.cookies_browser.is_empty() && state.cookies_browser != "none" {
        let mut source = vec![json!(state.cookies_browser)];
        if !state.cookies_profile.is_empty() || !state.cookies_domain.is_empty() {
            source.push(if state.cookies_profile.is_empty() {
                Value::Null
            } else {
                json!(state.cookies_profile)
            });
        }
        if !state.cookies_domain.is_empty() {
            source.extend([Value::Null, Value::Null, json!(state.cookies_domain)]);
        }
        auth.insert("cookies".into(), Value::Array(source));
        auth.insert("cookies-update".into(), json!(state.cookies_update));
    }
    if !state.username.is_empty() {
        auth.insert("username".into(), json!(state.username));
    }
    if !state.secret_key.is_empty() && !state.secret_value.is_empty() {
        auth.insert(state.secret_key.clone(), json!(state.secret_value));
    }
    if !state.extra_auth_key.is_empty() && !state.extra_auth_value.is_empty() {
        auth.insert(state.extra_auth_key.clone(), json!(state.extra_auth_value));
    }
    if !auth.is_empty() {
        let category = state.auth_category.trim().to_lowercase();
        let mut auth_keys: Vec<&str> = gdl_core::MANAGED_AUTH_KEYS.to_vec();
        for k in [&state.secret_key, &state.extra_auth_key] {
            if !k.is_empty() && !auth_keys.contains(&k.as_str()) {
                auth_keys.push(k);
            }
        }
        if !category.is_empty() {
            let current = ex.get(&category).cloned().unwrap_or_else(|| json!({}));
            let mut clean = current.as_object().cloned().unwrap_or_default();
            clean.retain(|key, _| {
                !auth_keys.contains(&key.as_str()) && !gdl_core::is_sensitive_option_key(key)
            });
            ex.insert(
                category,
                merge_dict(&Value::Object(clean), &Value::Object(auth)),
            );
        } else {
            ex.retain(|key, _| {
                !auth_keys.contains(&key.as_str()) && !gdl_core::is_sensitive_option_key(key)
            });
            ex.extend(auth);
        }
    }
    if state.archive_enabled && !state.archive_path.is_empty() {
        ex.insert("archive".into(), json!(state.archive_path));
        ex.insert(
            "archive-pragma".into(),
            json!(["journal_mode=WAL", "synchronous=NORMAL"]),
        );
    }
    if state.retries > 0 {
        ex.insert("retries".into(), json!(state.retries));
    }
    if state.timeout > 0 {
        ex.insert("timeout".into(), json!(state.timeout));
    }
    for (key, value) in [
        ("sleep-request", &state.sleep_request),
        ("sleep-429", &state.sleep_429),
        ("proxy", &state.proxy),
        ("user-agent", &state.user_agent),
    ] {
        if !value.is_empty() {
            ex.insert(key.into(), json!(value));
        }
    }
    if state.windows_filenames {
        ex.insert("path-restrict".into(), json!("windows"));
        ex.insert("path-replace".into(), json!("_"));
        ex.insert("path-strip".into(), json!("windows"));
    }
    let old_pp = existing
        .and_then(|v| v.get("extractor"))
        .and_then(|v| v.get("postprocessors"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut pp = Vec::new();
    for mut item in old_pp {
        if let Some(obj) = item.as_object_mut() {
            match obj.get("name").and_then(Value::as_str).unwrap_or("") {
                "metadata" => {
                    let info = obj.get("filename").and_then(Value::as_str) == Some("info.json");
                    if if info {
                        !state.info_json
                    } else {
                        !state.metadata_json
                    } {
                        continue;
                    }
                }
                "zip" => {
                    if !["zip", "cbz"].contains(&state.archive_format.as_str()) {
                        continue;
                    }
                    if state.archive_format == "cbz"
                        || obj.get("extension").and_then(Value::as_str) == Some("cbz")
                    {
                        obj.insert("extension".into(), json!(state.archive_format));
                    }
                }
                _ => {}
            }
        }
        pp.push(item);
    }
    if state.metadata_json
        && !pp.iter().any(|v| {
            v.get("name").and_then(Value::as_str) == Some("metadata")
                && v.get("filename").and_then(Value::as_str) != Some("info.json")
        })
    {
        pp.push(json!({"name":"metadata"}));
    }
    if state.info_json
        && !pp.iter().any(|v| {
            v.get("name").and_then(Value::as_str) == Some("metadata")
                && v.get("filename").and_then(Value::as_str) == Some("info.json")
        })
    {
        pp.push(json!({"name":"metadata","event":"init","filename":"info.json"}));
    }
    if ["zip", "cbz"].contains(&state.archive_format.as_str())
        && !pp
            .iter()
            .any(|v| v.get("name").and_then(Value::as_str) == Some("zip"))
    {
        if state.archive_format == "cbz" {
            pp.push(json!({"name":"zip","extension":"cbz"}));
        } else {
            pp.push(json!({"name":"zip"}));
        }
    }
    if pp.is_empty() {
        ex.remove("postprocessors");
    } else {
        ex.insert("postprocessors".into(), Value::Array(pp));
    }
    if let Some(blocks) = site_blocks.and_then(Value::as_object) {
        for (key, block) in blocks {
            let value = ex
                .get(key)
                .filter(|v| v.is_object())
                .map(|v| merge_dict(v, block))
                .unwrap_or_else(|| block.clone());
            ex.insert(key.clone(), value);
        }
    }
    root.insert("extractor".into(), Value::Object(ex));
    Value::Object(root)
}

pub fn config_defaults(data: &Value) -> Value {
    let ex = data.get("extractor").and_then(Value::as_object);
    let cookies = ex.and_then(|o| o.get("cookies"));
    let (browser, profile, domain, file) = match cookies {
        Some(Value::Array(items)) if !items.is_empty() => (
            python_scalar_string(&items[0]).to_lowercase(),
            items
                .get(1)
                .filter(|v| python_truthy(v))
                .map(python_scalar_string)
                .unwrap_or_default(),
            items
                .get(4)
                .filter(|v| python_truthy(v))
                .map(python_scalar_string)
                .unwrap_or_default(),
            String::new(),
        ),
        Some(Value::String(v)) => ("none".into(), String::new(), String::new(), v.clone()),
        _ => ("none".into(), String::new(), String::new(), String::new()),
    };
    let dir = ex.and_then(|o| o.get("directory"));
    let exact = dir.is_some_and(|v| v.as_array().is_some_and(Vec::is_empty));
    let directories: Vec<String> = match dir {
        Some(Value::Array(a)) => a.iter().map(python_scalar_string).collect(),
        Some(Value::String(s)) => vec![s.clone()],
        _ => Vec::new(),
    };
    let pp = ex
        .and_then(|o| o.get("postprocessors"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let has = |name: &str, filename: Option<&str>| {
        pp.iter().any(|item| {
            item.get("name").and_then(Value::as_str) == Some(name)
                && filename.is_none_or(|f| item.get("filename").and_then(Value::as_str) == Some(f))
        })
    };
    json!({
        "destination": ex.and_then(|o|o.get("base-directory")).cloned().unwrap_or(json!("")),
        "exact_destination": exact, "directory": directories,
        "filename": ex.and_then(|o|o.get("filename")).cloned().unwrap_or(json!("")),
        "cookies_browser": browser, "cookies_profile": profile, "cookies_domain": domain, "cookies_file": file,
        "cookies_update": match ex.and_then(|o| o.get("cookies-update")) {
            Some(Value::Bool(value)) => *value,
            Some(Value::Number(number)) => number.as_f64().is_some_and(|v| v != 0.0),
            Some(value) => gdl_core::safe_bool(value.as_str(), true),
            None => true,
        },
        "archive_enabled": ex.and_then(|o|o.get("archive")).is_some_and(python_truthy),
        "archive_path": ex.and_then(|o|o.get("archive")).cloned().unwrap_or(json!("")),
        "retries": ex.and_then(|o|o.get("retries")).cloned().unwrap_or(json!(0)),
        "timeout": ex.and_then(|o|o.get("timeout")).cloned().unwrap_or(json!(0)),
        "sleep_request": ex.and_then(|o|o.get("sleep-request")).cloned().unwrap_or(json!("")),
        "sleep_429": ex.and_then(|o|o.get("sleep-429")).cloned().unwrap_or(json!("")),
        "proxy": ex.and_then(|o|o.get("proxy")).cloned().unwrap_or(json!("")),
        "user_agent": ex.and_then(|o|o.get("user-agent")).cloned().unwrap_or(json!("")),
        "windows_filenames": ex.and_then(|o|o.get("path-restrict")).and_then(Value::as_str)==Some("windows"),
        "metadata_json": pp.iter().any(|v|v.get("name").and_then(Value::as_str)==Some("metadata") && v.get("filename").and_then(Value::as_str)!=Some("info.json")),
        "info_json": has("metadata",Some("info.json")),
        "archive_format": pp.iter().find(|v| v.get("name").and_then(Value::as_str)==Some("zip")).map(|v| if v.get("extension").and_then(Value::as_str)==Some("cbz") {"cbz"} else {"zip"}).unwrap_or("none")
    })
}

fn python_scalar_string(value: &Value) -> String {
    match value {
        Value::Null => "None".to_owned(),
        Value::Bool(true) => "True".to_owned(),
        Value::Bool(false) => "False".to_owned(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn python_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64().is_some_and(|value| value != 0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(value) => !value.is_empty(),
        Value::Object(value) => !value.is_empty(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_values() {
        assert_eq!(parse_typed_config_value("yes", "boolean"), Ok(json!(true)));
        assert!(parse_typed_config_value("NaN", "number").is_err());
    }
    #[test]
    fn oauth_validation() {
        assert_eq!(
            composer_oauth_target("reddit", ""),
            Ok("oauth:reddit".into())
        );
        assert!(composer_oauth_target("mastodon", "https://example.social").is_ok());
        assert_eq!(
            composer_oauth_target("mastodon", "https://mastodon.social/"),
            Ok("oauth:mastodon:https://mastodon.social/".into())
        );
    }
    #[test]
    fn mastodon_validation_parity_regressions() {
        for instance in [
            "example.social:nope",
            "example.social:0",
            "example.social:65536",
            "example.social:999999999999999999999",
            "https://example.social/path",
            "https://user@example.social",
            "https://example.social?query",
            "https://example.social#fragment",
        ] {
            assert!(
                composer_oauth_target("mastodon", instance).is_err(),
                "{instance}"
            );
        }
        assert!(composer_oauth_target("mastodon", "HtTpS://example.social:443/").is_ok());
        assert!(composer_oauth_target("mastodon", "münchen.example").is_ok());
    }
    #[test]
    fn redacts_nested() {
        assert_eq!(
            redact_auth_config(&json!({"password":"x","ok":1}), &[]),
            json!({"password":"<hidden>","ok":1})
        );
    }
    #[test]
    fn archive_settings() {
        assert!(site_archive_options("", false, "").is_err());
    }
    #[test]
    fn config_example() {
        assert_eq!(config_example_value("x [1,2]"), Some(json!([1, 2])));
        assert_eq!(
            config_example_value("Range: [1, 2] (default)"),
            Some(json!([1, 2]))
        );
        assert_eq!(
            config_example_value("[\"{category}\"]\n{\"a\":1}"),
            Some(json!(["{category}"]))
        );
    }

    #[test]
    fn composer_python_parity_regressions() {
        assert_eq!(parse_typed_config_value("raw", ""), Ok(json!("raw")));
        assert_eq!(parse_typed_config_value("1_0", "integer"), Ok(json!(10)));
        assert_eq!(parse_typed_config_value("1_0.5", "number"), Ok(json!(10.5)));
        assert_eq!(
            parse_typed_config_value("99999999999999999999", "integer")
                .expect("bigint")
                .to_string(),
            "99999999999999999999"
        );
        let general = Map::new();
        let sites = serde_json::from_value::<Map<String, Value>>(json!({"pixiv":{"timeout":45}}))
            .expect("sites");
        let removals = serde_json::from_value::<Map<String, Value>>(json!({"pixiv":["timeout"]}))
            .expect("removals");
        assert_eq!(
            apply_config_editor_drafts_full(&json!({}), &general, &sites, &[], &removals),
            json!({"extractor":{"pixiv":{"timeout":45}}})
        );
        let path = vec![
            gdl_config::ConfigPathPart::Key("output".into()),
            gdl_config::ConfigPathPart::Key("progress".into()),
        ];
        assert!(
            apply_config_path_drafts(&json!({"output":"invalid"}), &[(path, json!(true))], &[])
                .is_err()
        );
        assert!(
            pixiv_site_options(&[], false, false, false, false, "bogus", "bogus")
                .expect_err("invalid Pixiv options")
                .contains("Ugoira")
        );
    }

    #[test]
    fn option_catalog_and_defaults_keep_python_curated_values() {
        let general = config_option_definitions("");
        assert!(general.iter().any(|spec| spec.key == "metadata-parent"));
        let reddit = config_option_definitions("reddit");
        let api = reddit
            .iter()
            .find(|spec| spec.key == "api")
            .expect("reddit api");
        assert_eq!(api.default, json!("auto"));
        assert_eq!(api.group, "API");
        assert!(reddit.iter().any(|spec| spec.key == "user-agent-oauth"));
        assert!(!reddit.iter().any(|spec| spec.key == "user.only"));
        let pixiv = config_option_definitions("pixiv");
        assert!(!pixiv.iter().any(|spec| spec.key.contains('.')));
        let videos = config_option_definitions("reddit")
            .into_iter()
            .find(|spec| spec.key == "videos")
            .expect("video option");
        assert_eq!(videos.choice_help.len(), 4);

        let defaults = config_defaults(&json!({"extractor":{
            "cookies-update":0,
            "cookies":[42,7],
            "directory":[null,true,5,"x"],
            "postprocessors":[{"name":"zip"},{"name":"zip","extension":"cbz"}]
        }}));
        assert_eq!(defaults["cookies_update"], false);
        assert_eq!(defaults["cookies_browser"], "42");
        assert_eq!(defaults["cookies_profile"], "7");
        assert_eq!(defaults["directory"], json!(["None", "True", "5", "x"]));
        assert_eq!(defaults["archive_format"], "zip");
    }

    #[test]
    fn config_reader_preserves_big_json_integers() {
        let path = std::env::temp_dir().join(format!("gdl-bigint-{}.json", std::process::id()));
        std::fs::write(&path, r#"{"id":123456789012345678901234567890}"#).expect("fixture");
        let (config, error) = read_json_config(Some(path.to_string_lossy().as_ref()), true);
        assert!(error.is_none(), "{error:?}");
        assert_eq!(config["id"].to_string(), "123456789012345678901234567890");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn config_reader_formats_json_error_like_python() {
        let path = std::env::temp_dir().join(format!("gdl-bad-json-{}.json", std::process::id()));
        std::fs::write(&path, r#"{"extractor" {}}"#).expect("fixture");
        let (_, error) = read_json_config(Some(path.to_string_lossy().as_ref()), true);
        assert!(
            error
                .as_deref()
                .is_some_and(|error| error.starts_with("Invalid JSON at line 1, column "))
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn config_reader_accepts_utf8_bom_and_utf16() {
        let base = std::env::temp_dir().join(format!("gdl-bom-config-{}", std::process::id()));
        let utf8 = base.with_extension("utf8.json");
        std::fs::write(&utf8, b"\xef\xbb\xbf{\"extractor\":{}}").expect("utf8 fixture");
        assert_eq!(
            read_json_config(Some(utf8.to_string_lossy().as_ref()), true),
            (json!({"extractor":{}}), None)
        );
        let utf16 = base.with_extension("utf16.json");
        let mut encoded = vec![0xff, 0xfe];
        for unit in "{\"extractor\":{}}".encode_utf16() {
            encoded.extend(unit.to_le_bytes());
        }
        std::fs::write(&utf16, encoded).expect("utf16 fixture");
        assert_eq!(
            read_json_config(Some(utf16.to_string_lossy().as_ref()), true),
            (json!({"extractor":{}}), None)
        );
        let _ = std::fs::remove_file(utf8);
        let _ = std::fs::remove_file(utf16);
    }
}
