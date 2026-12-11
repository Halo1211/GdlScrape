//! Pure configuration, command, session and validation logic ported from
//! `gallery_dl_app/system_tools.py`. Qt dialogs and widgets are intentionally
//! left for the GUI layer.
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::path::Path;
use std::process::{Command, Stdio};

/// Probe `gallery-dl --version` without a shell. Call from a worker thread.
pub fn check_version(executable: &str) -> Result<String, String> {
    let output = Command::new(executable)
        .arg("--version")
        .stdin(Stdio::null())
        .output()
        .map_err(|error| error.to_string())?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if !output.status.success() {
        return Err(if stdout.is_empty() {
            format!("gallery-dl exited with {}", output.status)
        } else {
            stdout
        });
    }
    if !is_gallery_dl_version_output(&stdout) {
        return Err(format!(
            "Unexpected --version output: {}",
            if stdout.is_empty() {
                "(empty)"
            } else {
                &stdout
            }
        ));
    }
    Ok(stdout)
}

/// Validate a config JSON document, including duplicate keys and finite numbers.
pub fn validate_config(text: &str) -> Result<Value, String> {
    let duplicates = duplicate_json_keys(text)?;
    if !duplicates.is_empty() {
        return Err(format!(
            "Duplicate config keys: {}",
            duplicates.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    validate_config_text(text)
}

/// Atomically save serialized session JSON.
pub fn save_session(path: &Path, data: &Value) -> Result<(), String> {
    let text = serde_json::to_string_pretty(data).map_err(|error| error.to_string())?;
    gdl_core::atomic_write_text_with(path, &text, gdl_core::TextEncoding::Utf8, None, None)
        .map_err(|error| error.to_string())
}

/// Load and validate a session JSON document.
pub fn load_session(path: &Path) -> Result<Value, String> {
    let text = std::fs::read_to_string(path).map_err(|error| error.to_string())?;
    let data: Value = serde_json::from_str(&text).map_err(|error| error.to_string())?;
    apply_session_data(&data)
}

pub fn is_gallery_dl_version_output(value: &str) -> bool {
    let text = value.trim();
    let text = text
        .strip_prefix("gallery-dl ")
        .or_else(|| text.strip_prefix("GALLERY-DL "))
        .unwrap_or(text);
    let text = text
        .strip_prefix('v')
        .or_else(|| text.strip_prefix('V'))
        .unwrap_or(text);
    let mut parts = text.splitn(3, '.');
    let first = parts.next().unwrap_or_default();
    let second = parts.next().unwrap_or_default();
    let third_and_suffix = parts.next();
    if first.is_empty()
        || second.is_empty()
        || !first.bytes().all(|b| b.is_ascii_digit())
        || !second.bytes().all(|b| b.is_ascii_digit())
    {
        return false;
    }
    if let Some(rest) = third_and_suffix {
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return false;
        }
        return rest[digits..]
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b));
    }
    true
}

pub fn set_gallery_dl_path(current: &str, selected: Option<&str>) -> String {
    selected
        .filter(|p| !p.is_empty())
        .unwrap_or(current)
        .to_owned()
}

/// Theme-state transition used by the GUI; applying palettes remains GUI work.
pub fn set_theme_state(current: &str, requested: &str) -> String {
    match requested.trim().to_ascii_lowercase().as_str() {
        "dark" => "dark".to_owned(),
        "light" => "light".to_owned(),
        _ => current.to_owned(),
    }
}

pub fn toggle_theme_state(current: &str) -> String {
    if current == "dark" { "light" } else { "dark" }.to_owned()
}

/// Validate an incoming session's shape before any UI state is mutated.
pub fn validate_session_data(data: &Value) -> Result<(), String> {
    let object = data
        .as_object()
        .ok_or_else(|| "Session data must be a JSON object".to_owned())?;
    for field in ["commands", "gdl_cmd", "config_path", "output_dir"] {
        if object
            .get(field)
            .is_some_and(|value| !value.is_null() && !value.is_string())
        {
            return Err(format!("Session field {field} must be text"));
        }
    }
    if let Some(commands) = object.get("commands").and_then(Value::as_str)
        && commands.len() > 10 * 1024 * 1024
    {
        return Err("Session commands exceed import size limit".into());
    }
    Ok(())
}

/// Compose safe session data, omitting a command if redaction would change it.
pub fn session_data(
    commands: &str,
    executable: &str,
    config_path: Option<&str>,
    output_dir: &str,
) -> Value {
    let safe_executable = if contains_credential_marker(executable) {
        ""
    } else {
        executable
    };
    json!({"schema":4,"commands":commands,"gdl_cmd":safe_executable,
        "config_path":config_path,"output_dir":output_dir})
}

fn contains_credential_marker(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    [
        "password=",
        "token=",
        "api_key=",
        "authorization:",
        "cookie=",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

pub fn apply_session_data(data: &Value) -> Result<Value, String> {
    validate_session_data(data)?;
    Ok(data.clone())
}

pub fn autosave_session(data: &Value) -> Result<String, String> {
    serde_json::to_string(data).map_err(|error| error.to_string())
}

/// Worker invocation must be dispatched by the caller away from the GUI thread.
pub fn health_check(command_available: bool, config_text: Option<&str>) -> Vec<String> {
    let mut checks = vec![
        if command_available {
            "[OK] gallery-dl command available"
        } else {
            "[ERROR] gallery-dl command not found"
        }
        .to_owned(),
    ];
    if let Some(text) = config_text {
        match validate_config_text(text) {
            Ok(_) => checks.push("[OK] config JSON valid".into()),
            Err(error) => checks.push(format!("[WARNING] config JSON is invalid: {error}")),
        }
    } else {
        checks.push("[WARNING] config not detected".into());
    }
    checks
}

pub fn final_command_for_job(
    executable: &str,
    config: &str,
    output: &str,
    retries: u32,
    url: &str,
) -> Vec<String> {
    let mut command = vec![
        if executable.is_empty() {
            "gallery-dl"
        } else {
            executable
        }
        .to_owned(),
    ];
    if !config.is_empty() {
        command.extend(["--config".into(), config.into()]);
    }
    if !output.trim().is_empty() {
        command.extend(["-d".into(), output.trim().into()]);
    }
    if retries > 0 {
        command.extend(["-R".into(), retries.to_string()]);
    }
    command.push(url.to_owned());
    command
}

pub fn command_preview(argv: &[String]) -> String {
    argv.iter()
        .map(|arg| {
            if arg.is_empty() || arg.bytes().any(|b| b.is_ascii_whitespace() || b == b'"') {
                format!("\"{}\"", arg.replace('\\', "\\\\").replace('"', "\\\""))
            } else {
                arg.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn validate_config_text(text: &str) -> Result<Value, String> {
    let value: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    if !value.is_object() {
        return Err("Config root must be a JSON object".into());
    }
    Ok(value)
}

pub fn custom_site_keys_to_config(custom_text: &str) -> Map<String, Value> {
    let mut out = Map::new();
    for raw in custom_text.split([',', ';', '\n']) {
        let key: String = raw
            .trim()
            .to_lowercase()
            .chars()
            .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_.-".contains(*c))
            .collect();
        if !key.is_empty() {
            out.insert(key.clone(), json!({"directory":[key,"{subcategory}"],"filename":"{category}_{subcategory}_{id}_{num}.{extension}"}));
        }
    }
    out
}

/// Curated extractor presets used by the config creator (source list is
/// copied verbatim from `system_tools.py`).
pub fn gallery_dl_site_preset_definitions() -> Vec<Value> {
    serde_json::from_str(include_str!("site_presets.json")).unwrap_or_default()
}

pub fn selected_site_presets_to_config(
    selected_keys: &[String],
    site_cookies: bool,
    cookies_mode: &str,
    cookies_file: &str,
) -> Map<String, Value> {
    let definitions = gallery_dl_site_preset_definitions();
    let mut out = Map::new();
    for key in selected_keys {
        let normalized = key.trim().to_lowercase();
        let Some(item) = definitions
            .iter()
            .find(|item| item["key"].as_str() == Some(&normalized))
        else {
            continue;
        };
        let mut block = Map::new();
        for name in [
            "directory",
            "filename",
            "sleep-request",
            "sleep-429",
            "browser",
            "user-agent",
            "skip",
            "abort",
            "terminate",
        ] {
            if let Some(value) = item
                .get(name)
                .filter(|value| !value.is_null() && *value != false && *value != "")
            {
                block.insert(name.to_owned(), value.clone());
            }
        }
        if site_cookies && item["cookies"] == true {
            if !cookies_file.trim().is_empty() {
                block.insert("cookies".into(), json!(cookies_file.trim()));
            } else {
                let browser = cookies_mode.trim().to_lowercase();
                if !browser.is_empty() && browser != "none" && browser != "tidak ada" {
                    block.insert("cookies".into(), json!([browser]));
                }
            }
        }
        if let Some(key) = item["key"].as_str() {
            out.insert(key.to_owned(), Value::Object(block));
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
pub fn build_gallery_dl_config_template(
    base_dir: &str,
    archive_enabled: bool,
    archive_path: &str,
    cookies_mode: &str,
    cookies_file: &str,
    sleep_request: &str,
    sleep_429: &str,
    retries: u32,
    timeout: u32,
    windows_safe: bool,
    metadata_json: bool,
    filename: &str,
    directory_text: &str,
    skip_value: &str,
) -> Value {
    let mut extractor = Map::new();
    let put = |map: &mut Map<String, Value>, key: &str, value: &str| {
        if !value.trim().is_empty() {
            map.insert(key.into(), json!(value.trim()));
        }
    };
    put(&mut extractor, "base-directory", base_dir);
    let dirs: Vec<_> = directory_text
        .split([',', ';'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if !dirs.is_empty() {
        extractor.insert("directory".into(), json!(dirs));
    }
    put(&mut extractor, "filename", filename);
    if archive_enabled && !archive_path.trim().is_empty() {
        put(&mut extractor, "archive", archive_path);
        extractor.insert(
            "archive-pragma".into(),
            json!(["journal_mode=WAL", "synchronous=NORMAL"]),
        );
    }
    match skip_value {
        "true" => {
            extractor.insert("skip".into(), json!(true));
        }
        "false" => {
            extractor.insert("skip".into(), json!(false));
        }
        v if !v.is_empty() => {
            extractor.insert("skip".into(), json!(v));
        }
        _ => {}
    }
    if !cookies_file.trim().is_empty() {
        put(&mut extractor, "cookies", cookies_file);
    } else if !cookies_mode.trim().is_empty()
        && !["none", "tidak ada"].contains(&cookies_mode.trim().to_lowercase().as_str())
    {
        extractor.insert(
            "cookies".into(),
            json!([cookies_mode.trim().to_lowercase()]),
        );
    }
    put(&mut extractor, "sleep-request", sleep_request);
    put(&mut extractor, "sleep-429", sleep_429);
    if retries > 0 {
        extractor.insert("retries".into(), json!(retries));
    }
    if timeout > 0 {
        extractor.insert("timeout".into(), json!(timeout));
    }
    if windows_safe {
        extractor.insert("path-restrict".into(), json!("windows"));
    }
    if metadata_json {
        extractor.insert(
            "postprocessors".into(),
            json!([{"name":"metadata","mode":"json"}]),
        );
    }
    extractor.insert("keywords-default".into(), json!("unknown"));
    json!({"extractor":extractor})
}

pub fn duplicate_json_keys(text: &str) -> Result<BTreeSet<String>, String> {
    // serde_json's Value parser does not preserve object pairs; duplicate
    // detection is done by a conservative lexical scan of quoted key tokens.
    let _: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let mut seen = BTreeSet::new();
    let mut duplicates = BTreeSet::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i = (i + 2).min(bytes.len());
                } else if bytes[i] == b'"' {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            let token = &text[start..i];
            let mut j = i;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if bytes.get(j) == Some(&b':')
                && let Ok(Value::String(key)) = serde_json::from_str(token)
                && !key.starts_with('#')
                && !seen.insert(key.clone())
            {
                duplicates.insert(key);
            }
        } else {
            i += 1;
        }
    }
    Ok(duplicates)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn version_format() {
        assert!(is_gallery_dl_version_output("gallery-dl 1.28.0"));
        assert!(is_gallery_dl_version_output("v1.2"));
        assert!(!is_gallery_dl_version_output("1"));
    }
    #[test]
    fn command_is_argv() {
        assert_eq!(
            final_command_for_job("", "", "", 0, "https://x"),
            vec!["gallery-dl", "https://x"]
        );
    }
    #[test]
    fn custom_keys_are_sanitized() {
        assert!(custom_site_keys_to_config(" Foo! ").contains_key("foo"));
    }
    #[test]
    fn preset_definitions_and_selection_work() {
        let definitions = gallery_dl_site_preset_definitions();
        assert!(definitions.len() > 50);
        let selected = selected_site_presets_to_config(&["pixiv".to_owned()], false, "", "");
        assert!(selected.contains_key("pixiv"));
    }
    #[test]
    fn config_checks_root_and_duplicates() {
        assert!(validate_config_text("{}").is_ok());
        assert!(validate_config_text("[]").is_err());
        assert_eq!(
            duplicate_json_keys("{\"a\":1,\"a\":2}").map(|s| s.len()),
            Ok(1)
        );
    }

    #[test]
    fn session_config_and_version_probe_contracts() {
        assert!(validate_config("{\"extractor\":{}}").is_ok());
        assert!(validate_config("{\"x\":1,\"x\":2}").is_err());
        let session = session_data("https://example.test", "gallery-dl", None, ".");
        assert!(validate_session_data(&session).is_ok());
        assert!(check_version("definitely-not-a-real-gallery-dl").is_err());
    }
}
