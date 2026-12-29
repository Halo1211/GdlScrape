//! Pure configuration, command, session and validation logic ported from
//! `gallery_dl_app/system_tools.py`. Qt dialogs and widgets are intentionally
//! left for the GUI layer.
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Probe `gallery-dl --version` without a shell. Call from a worker thread.
pub fn check_version(executable: &str) -> Result<String, String> {
    let mut argv = gdl_core::command_string_to_argv(Some(executable));
    if argv.is_empty() {
        return Err("program not found".into());
    }
    argv = gdl_core::insert_gallery_dl_arguments(&argv, &["--version".to_owned()]);
    let program = argv.remove(0);
    let mut child = Command::new(program)
        .args(argv)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| error.to_string())?;
    // Drain both pipes on their own threads: a child that spawns a helper
    // inheriting the handles must not keep us blocked after it exits.
    let (stdout_tx, stdout_rx) = std::sync::mpsc::channel();
    let (stderr_tx, stderr_rx) = std::sync::mpsc::channel();
    if let Some(reader) = child.stdout.take() {
        std::thread::spawn(move || {
            let _ = stdout_tx.send(gdl_core::capture_process_output(reader));
        });
    }
    if let Some(reader) = child.stderr.take() {
        std::thread::spawn(move || {
            let _ = stderr_tx.send(gdl_core::capture_process_output(reader));
        });
    }
    // Python's CommandProbeWorker uses communicate(timeout=12) and kills the
    // child on expiry; never block a worker thread forever on a hung binary.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(12);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("gallery-dl --version timed out after 12 seconds".into());
            }
            Err(error) => return Err(error.to_string()),
        }
    };
    // A grandchild may still hold the pipe handles; never wait forever.
    let drain = std::time::Duration::from_secs(2);
    let stdout_bytes = stdout_rx.recv_timeout(drain).unwrap_or_default();
    let stderr_bytes = stderr_rx.recv_timeout(drain).unwrap_or_default();
    let stdout = String::from_utf8_lossy(&stdout_bytes).trim().to_owned();
    if !status.success() {
        let stderr = String::from_utf8_lossy(&stderr_bytes);
        let diagnostic = [stdout.as_str(), stderr.trim()]
            .into_iter()
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        return Err(if diagnostic.is_empty() {
            format!("gallery-dl exited with {status}")
        } else {
            gdl_core::redact_sensitive_text(&diagnostic)
        });
    }
    if !is_gallery_dl_version_output(&stdout) {
        let rendered = if stdout.is_empty() {
            "(empty)".to_owned()
        } else {
            gdl_core::redact_sensitive_text(&stdout)
        };
        return Err(format!("Unexpected --version output: {rendered}"));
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
    let text = gdl_core::read_text_safely(path)?;
    let data: Value = serde_json::from_str(&text).map_err(|error| error.to_string())?;
    apply_session_data(&data)
}

pub fn is_gallery_dl_version_output(value: &str) -> bool {
    let text = value.trim();
    let text = if text
        .get(..10)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("gallery-dl"))
    {
        let Some(after_label) = text.get(10..) else {
            return false;
        };
        if after_label.is_empty() || !after_label.starts_with(char::is_whitespace) {
            return false;
        }
        after_label.trim_start_matches(char::is_whitespace)
    } else {
        text
    };
    let text = text.strip_prefix(['v', 'V']).unwrap_or(text);
    let bytes = text.as_bytes();
    let digits = |start: usize| {
        let mut end = start;
        while bytes.get(end).is_some_and(u8::is_ascii_digit) {
            end += 1;
        }
        end
    };
    let first_end = digits(0);
    if first_end == 0 || bytes.get(first_end) != Some(&b'.') {
        return false;
    }
    let second_end = digits(first_end + 1);
    if second_end == first_end + 1 {
        return false;
    }
    bytes[second_end..]
        .iter()
        .all(|byte| byte.is_ascii_alphanumeric() || b"._+-".contains(byte))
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
    // Reject unparseable command text before the caller mutates any state.
    if let Some(commands) = object.get("commands").and_then(Value::as_str) {
        gdl_core::parse_text_database(commands)
            .map_err(|error| format!("Session commands are invalid: {error}"))?;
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
    let safe_executable = if gdl_core::redact_sensitive_text(executable) != executable {
        ""
    } else {
        executable
    };
    json!({"schema":4,"commands":gdl_core::redact_sensitive_database_text(commands),
        "gdl_cmd":safe_executable,
        "config_path":config_path,"output_dir":output_dir})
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
    let mut command = gdl_core::command_string_to_argv(Some(if executable.is_empty() {
        "gallery-dl"
    } else {
        executable
    }));
    if command.is_empty() {
        command.push("gallery-dl".into());
    }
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
        .map(|arg| gdl_core::quote_arg_for_preview(arg))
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

const GALLERY_DL_CONFIG_GUIDE_EN_TEMPLATE: &str = r#"gallery-dl Config Guide
=======================

Active config path in this GUI:
__PATH_HINT__

1) What config does
-------------------
A gallery-dl config is a JSON file for default settings. It prevents repeating the same options in every command.

Basic structure:
{
  "extractor": {
    "base-directory": "~/gallery-dl/",
    "directory": ["{category}", "{subcategory}", "{user[id]}"],
    "filename": "{id}_{filename}.{extension}",
    "archive": "~/gallery-dl/archive.sqlite3",
    "skip": true
  }
}

2) Output and filenames
-----------------------
- extractor.base-directory = base folder for all downloads.
- extractor.directory = subfolder pattern, usually a list.
- extractor.filename = downloaded filename pattern.

Windows-safe example:
{
  "extractor": {
    "base-directory": "D:/Rips/gallery-dl/",
    "directory": ["{category}", "{user[id]}"],
    "filename": "{id}_{num}.{extension}",
    "path-restrict": "windows"
  }
}

3) Archive to skip re-downloads
-------------------------------
The archive stores downloaded item IDs and helps prevent duplicates.

Example:
{
  "extractor": {
    "archive": "~/gallery-dl/archive.sqlite3",
    "archive-pragma": ["journal_mode=WAL", "synchronous=NORMAL"],
    "skip": true
  }
}

skip meanings:
- true = skip existing/archive-known files.
- false = overwrite.
- "abort" = stop extractor after a skip.
- "abort:5" = stop after 5 consecutive skips.

4) Cookies and login
--------------------
For login-required sites, use cookies. extractor.cookies can be:
- cookies.txt path,
- name-value object,
- browser profile list.

Firefox browser cookies example:
{
  "extractor": {
    "cookies": ["firefox"]
  }
}

cookies.txt example:
{
  "extractor": {
    "cookies": "D:/cookies/cookies.txt"
  }
}

5) Rate-limit and network stability
-----------------------------------
Use sleep settings to reduce 429/rate-limit errors.

Example:
{
  "extractor": {
    "sleep-request": "1.0-2.0",
    "sleep-429": "60-180",
    "retries": 5,
    "timeout": 30
  }
}

6) Metadata and postprocessors
------------------------------
Save metadata with:
{
  "extractor": {
    "postprocessors": [
      {"name": "metadata", "mode": "json"}
    ]
  }
}

7) Site-specific settings
-------------------------
Global settings go under extractor. Site-specific settings go under extractor.<site>.

Example:
{
  "extractor": {
    "base-directory": "D:/Rips/gallery-dl/",
    "archive": "D:/Rips/gallery-dl/archive.sqlite3",
    "pixiv": {
      "filename": "{id}_p{num}.{extension}",
      "directory": ["Pixiv", "{user[id]}"]
    },
    "twitter": {
      "text-tweets": true,
      "postprocessors": ["content"]
    }
  }
}

8) How this GUI uses config
---------------------------
- Select/check config path in System.
- Open/Create Config opens the file.
- Download Composer creates jobs and reusable defaults without duplicate inputs.
- If an input command already has --config, the GUI will not add another config option.
- If an input command has no --config, the active config path is used when the file exists.

9) Safety tips
--------------
- Backup your config before major edits.
- Validate JSON after editing.
- Use / in Windows paths to keep JSON readable.
- Do not share configs containing sensitive tokens/cookies.
"#;

const GALLERY_DL_CONFIG_GUIDE_INDONESIAN_TEMPLATE: &str = r#"Panduan Config gallery-dl
==========================

Lokasi config aktif di GUI:
__PATH_HINT__

1) Fungsi config
----------------
Config gallery-dl adalah file JSON untuk menyimpan pengaturan default. Dengan config, user tidak perlu menulis opsi yang sama berulang-ulang di setiap command.

Struktur dasar:
{
  "extractor": {
    "base-directory": "~/gallery-dl/",
    "directory": ["{category}", "{subcategory}", "{user[id]}"],
    "filename": "{id}_{filename}.{extension}",
    "archive": "~/gallery-dl/archive.sqlite3",
    "skip": true
  }
}

2) Output dan nama file
-----------------------
- extractor.base-directory = folder dasar semua hasil download.
- extractor.directory = subfolder. Bisa berupa list, misalnya ["{category}", "{user[id]}"].
- extractor.filename = pola nama file.

Contoh aman Windows:
{
  "extractor": {
    "base-directory": "D:/Rips/gallery-dl/",
    "directory": ["{category}", "{user[id]}"],
    "filename": "{id}_{num}.{extension}",
    "path-restrict": "windows"
  }
}

3) Archive untuk skip download ulang
------------------------------------
Archive menyimpan ID file yang pernah diunduh. Ini membantu mencegah download ulang.

Contoh:
{
  "extractor": {
    "archive": "~/gallery-dl/archive.sqlite3",
    "archive-pragma": ["journal_mode=WAL", "synchronous=NORMAL"],
    "skip": true
  }
}

Makna skip:
- true = skip file yang sudah ada atau sudah tercatat di archive.
- false = overwrite.
- "abort" = hentikan extractor saat menemukan skip.
- "abort:5" = hentikan setelah 5 skip berturut-turut.

4) Cookies dan login
--------------------
Untuk situs yang butuh login, gunakan cookies. Di config, extractor.cookies dapat berupa:
- path cookies.txt,
- object name-value,
- list profil browser.

Contoh cookies browser Firefox:
{
  "extractor": {
    "cookies": ["firefox"]
  }
}

Contoh cookies.txt:
{
  "extractor": {
    "cookies": "D:/cookies/cookies.txt"
  }
}

Catatan: kalau masih gagal login, pakai tombol Cookies browser di GUI atau command --cookies-from-browser untuk tes cepat.

5) Rate-limit dan stabilisasi jaringan
--------------------------------------
Gunakan sleep agar lebih ramah server dan mengurangi error 429.

Contoh:
{
  "extractor": {
    "sleep-request": "1.0-2.0",
    "sleep-429": "60-180",
    "retries": 5,
    "timeout": 30
  }
}

6) Metadata dan postprocessor
-----------------------------
Untuk menyimpan metadata:
{
  "extractor": {
    "postprocessors": [
      {"name": "metadata", "mode": "json"}
    ]
  }
}

7) Setting khusus situs
-----------------------
Setting global diletakkan di extractor. Setting khusus situs diletakkan di extractor.<nama situs>.

Contoh:
{
  "extractor": {
    "base-directory": "D:/Rips/gallery-dl/",
    "archive": "D:/Rips/gallery-dl/archive.sqlite3",
    "pixiv": {
      "filename": "{id}_p{num}.{extension}",
      "directory": ["Pixiv", "{user[id]}"]
    },
    "twitter": {
      "text-tweets": true,
      "postprocessors": ["content"]
    }
  }
}

8) Cara pakai di GUI ini
------------------------
- Pilih/cek path config di panel Sistem.
- Klik Buka/Buat Config untuk membuka file.
- Klik Panduan/Buat Config untuk membuat template otomatis.
- Jika command input sudah punya --config, GUI tidak akan menambahkan config lagi.
- Jika command input tidak punya --config, GUI memakai config path aktif bila file config ada.

9) Tips aman
------------
- Backup config sebelum edit besar.
- Validasi JSON setelah edit.
- Gunakan slash / untuk path Windows agar JSON lebih mudah dibaca.
- Jangan simpan token/cookies sensitif di file yang akan dibagikan.
"#;

/// `SystemToolsMixin._gallery_dl_config_guide_text`.
///
/// `config_path` plays the role of `self.config_path`. When it is empty,
/// `gallery-dl`'s detected config location (or the conventional home config
/// location) is used, just like the Python `or detect_config_path() or ...`.
pub fn gallery_dl_config_guide_text(indonesian: bool, config_path: &str) -> String {
    let path_hint = gallery_dl_config_guide_path_hint(config_path);
    let template = if indonesian {
        GALLERY_DL_CONFIG_GUIDE_INDONESIAN_TEMPLATE
    } else {
        GALLERY_DL_CONFIG_GUIDE_EN_TEMPLATE
    };
    template.replace("__PATH_HINT__", &path_hint)
}

pub fn gallery_dl_config_guide_path_hint(config_path: &str) -> String {
    if !config_path.is_empty() {
        return config_path.to_owned();
    }
    if let Some(detected) = gdl_core::detect_config_path().filter(|path| !path.is_empty()) {
        return detected;
    }
    let home = home_directory().unwrap_or_else(|| PathBuf::from("."));
    home.join(".config")
        .join("gallery-dl")
        .join("config.json")
        .to_string_lossy()
        .into_owned()
}

fn home_directory() -> Option<PathBuf> {
    #[cfg(windows)]
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"));
    #[cfg(not(windows))]
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    home.map(PathBuf::from).or_else(|| {
        let drive = std::env::var_os("HOMEDRIVE")?;
        let directory = std::env::var_os("HOMEPATH")?;
        let mut path = PathBuf::from(drive);
        path.push(directory);
        Some(path)
    })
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
            out.insert(
                key.clone(),
                json!({
                    "directory": [key, "{subcategory}"],
                    "filename": "{category}_{subcategory}_{id}_{num}.{extension}",
                }),
            );
        }
    }
    out
}

/// Curated extractor presets used by the config creator (source list is
/// copied verbatim from `system_tools.py`).
pub fn gallery_dl_site_preset_definitions() -> Vec<Value> {
    serde_json::from_str(include_str!("site_presets.json")).unwrap_or_default()
}

fn py_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::Bool(true)) => true,
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(entries)) => !entries.is_empty(),
        Some(Value::Number(number)) => {
            if let Some(value) = number.as_i64() {
                value != 0
            } else if let Some(value) = number.as_u64() {
                value != 0
            } else if let Some(value) = number.as_f64() {
                value != 0.0
            } else {
                true
            }
        }
    }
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
            .find(|item| item.get("key").and_then(Value::as_str) == Some(normalized.as_str()))
        else {
            continue;
        };
        let mut block = Map::new();
        if py_truthy(item.get("directory"))
            && let Some(directory) = item.get("directory")
        {
            block.insert("directory".to_owned(), directory.clone());
        }
        if py_truthy(item.get("filename"))
            && let Some(filename) = item.get("filename")
        {
            block.insert("filename".to_owned(), filename.clone());
        }
        for name in [
            "sleep-request",
            "sleep-429",
            "browser",
            "user-agent",
            "skip",
            "abort",
            "terminate",
        ] {
            if py_truthy(item.get(name))
                && let Some(value) = item.get(name)
            {
                block.insert(name.to_owned(), value.clone());
            }
        }
        if site_cookies && py_truthy(item.get("cookies")) {
            let cookies_file = cookies_file.trim();
            if !cookies_file.is_empty() {
                block.insert("cookies".into(), json!(cookies_file));
            } else {
                let browser = cookies_mode.trim().to_lowercase();
                if !browser.is_empty() && browser != "none" && browser != "tidak ada" {
                    block.insert("cookies".into(), json!([browser]));
                }
            }
        }
        if !block.is_empty()
            && let Some(key) = item.get("key").and_then(Value::as_str)
        {
            out.insert(key.to_owned(), Value::Object(block));
        }
    }
    out
}

const CONFIG_SITE_PRESET_HELP_EN_TEMPLATE: &str = r#"Site / Extractor Presets
========================

gallery-dl config can contain global settings and site-specific settings:

{
  "extractor": {
    "base-directory": "D:/Rips/gallery-dl/",
    "filename": "{id}_{num}.{extension}",
    "pixiv": {
      "directory": ["Pixiv", "{user[id]}"],
      "filename": "{id}_p{num}.{extension}"
    }
  }
}

Available presets in this dialog:
__GROUPED__

Notes:
- One perfect keyword pattern cannot be forced for every site because each extractor exposes different metadata keys.
- These presets use broadly safe patterns. If folders/files need tuning, inspect keywords with:
  gallery-dl -K URL
  gallery-dl -E URL
- To list every extractor supported by your local gallery-dl version:
  gallery-dl --list-extractors
- If a site is missing here, add its category in the Custom field, for example: flickr, pixiv, kemono, coomer, danbooru.
- Category is the lowercase site name. Subcategory overrides can be added manually with extractor.<category>.<subcategory> when needed.
"#;

const CONFIG_SITE_PRESET_HELP_INDONESIAN_TEMPLATE: &str = r#"Preset Situs / Extractor
=========================

Config gallery-dl bisa punya setting global dan setting khusus situs:

{
  "extractor": {
    "base-directory": "D:/Rips/gallery-dl/",
    "filename": "{id}_{num}.{extension}",
    "pixiv": {
      "directory": ["Pixiv", "{user[id]}"],
      "filename": "{id}_p{num}.{extension}"
    }
  }
}

Preset yang tersedia di dialog ini:
__GROUPED__

Catatan penting:
- Tidak mungkin memaksa satu pola keyword sempurna untuk semua situs karena tiap extractor punya keyword berbeda.
- Preset ini memakai pola aman yang umum. Kalau nama folder/file masih kurang pas, cek keyword situs memakai command:
  gallery-dl -K URL
  gallery-dl -E URL
- Untuk melihat semua extractor yang didukung versi gallery-dl lokal:
  gallery-dl --list-extractors
- Jika situs belum ada di daftar, masukkan category di kolom Custom. Contoh: flickr, pixiv, kemono, coomer, danbooru.
- Category adalah nama lowercase situs. Subcategory bisa diatur manual dengan struktur extractor.<category>.<subcategory> jika perlu.
"#;

pub fn config_site_preset_help_text(indonesian: bool) -> String {
    let definitions = gallery_dl_site_preset_definitions();
    let mut by_group: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for item in &definitions {
        let group = item
            .get("group")
            .and_then(Value::as_str)
            .unwrap_or("Other")
            .to_owned();
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let key = item
            .get("key")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        by_group
            .entry(group)
            .or_default()
            .push(format!("{name} ({key})"));
    }
    let grouped = by_group
        .into_iter()
        .map(|(group, names)| format!("- {group}: {}", names.join(", ")))
        .collect::<Vec<_>>()
        .join("\n");
    let template = if indonesian {
        CONFIG_SITE_PRESET_HELP_INDONESIAN_TEMPLATE
    } else {
        CONFIG_SITE_PRESET_HELP_EN_TEMPLATE
    };
    template.replace("__GROUPED__", &grouped)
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
    site_presets: Option<&[String]>,
    site_cookies: bool,
    custom_sites: &str,
) -> Value {
    let mut extractor = Map::new();
    if !base_dir.trim().is_empty() {
        extractor.insert("base-directory".into(), json!(base_dir.trim()));
    }
    let directory_parts = directory_text
        .split([',', ';'])
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>();
    if !directory_parts.is_empty() {
        extractor.insert("directory".into(), json!(directory_parts));
    }
    if !filename.trim().is_empty() {
        extractor.insert("filename".into(), json!(filename.trim()));
    }
    if archive_enabled && !archive_path.trim().is_empty() {
        extractor.insert("archive".into(), json!(archive_path.trim()));
        extractor.insert(
            "archive-pragma".into(),
            json!(["journal_mode=WAL", "synchronous=NORMAL"]),
        );
    }
    if skip_value == "true" {
        extractor.insert("skip".into(), json!(true));
    } else if skip_value == "false" {
        extractor.insert("skip".into(), json!(false));
    } else if !skip_value.is_empty() {
        extractor.insert("skip".into(), json!(skip_value));
    }
    if !cookies_file.trim().is_empty() {
        extractor.insert("cookies".into(), json!(cookies_file.trim()));
    } else {
        let browser = cookies_mode.trim().to_lowercase();
        if !browser.is_empty() && !["none", "tidak ada"].contains(&browser.as_str()) {
            extractor.insert("cookies".into(), json!([browser]));
        }
    }
    if !sleep_request.trim().is_empty() {
        extractor.insert("sleep-request".into(), json!(sleep_request.trim()));
    }
    if !sleep_429.trim().is_empty() {
        extractor.insert("sleep-429".into(), json!(sleep_429.trim()));
    }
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
            json!([{"name": "metadata", "mode": "json"}]),
        );
    }
    // Make site presets more tolerant of missing metadata keys.
    if !extractor.contains_key("keywords-default") {
        extractor.insert("keywords-default".into(), json!("unknown"));
    }
    let selected_site_presets = match site_presets {
        Some(site_presets) => site_presets,
        None => &[],
    };
    let mut site_blocks = selected_site_presets_to_config(
        selected_site_presets,
        site_cookies,
        cookies_mode,
        cookies_file,
    );
    for (key, block) in custom_site_keys_to_config(custom_sites) {
        site_blocks.insert(key, block);
    }
    for (key, block) in site_blocks {
        if matches!(extractor.get(&key), Some(Value::Object(_))) {
            let mut merged_block = match extractor.get(&key) {
                Some(Value::Object(existing)) => existing.clone(),
                _ => Map::new(),
            };
            if let Value::Object(block) = block {
                for (name, value) in block {
                    merged_block.insert(name, value);
                }
            }
            extractor.insert(key, Value::Object(merged_block));
        } else {
            extractor.insert(key, block);
        }
    }
    json!({"extractor": extractor})
}

pub fn duplicate_json_keys(text: &str) -> Result<BTreeSet<String>, String> {
    // serde_json's Value parser does not preserve object pairs; duplicate
    // detection is done by a conservative lexical scan of quoted key tokens.
    let _: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let mut seen = Vec::<BTreeSet<String>>::new();
    let mut duplicates = BTreeSet::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{' {
            seen.push(BTreeSet::new());
            i += 1;
        } else if bytes[i] == b'}' {
            seen.pop();
            i += 1;
        } else if bytes[i] == b'"' {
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
                && seen
                    .last_mut()
                    .is_some_and(|object| !object.insert(key.clone()))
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

    const PYTHON_DUMMY_PREAMBLE: &str = r#"
import json
import sys

sys.path.insert(0, sys.argv[1])
from gallery_dl_app.system_tools import SystemToolsMixin


class Dummy(SystemToolsMixin):
    def __init__(self, payload):
        self.payload = payload
        self.config_path = payload.get("config_path", "")

    def _ui_is_indonesian(self):
        return bool(self.payload.get("indonesian", False))


payload = json.loads(sys.argv[2])
d = Dummy(payload)
"#;

    fn python_original(call: &str, payload: Value) -> Option<Value> {
        let python_available = Command::new("python")
            .args(["-I", "-c", "import PySide6.QtCore, PySide6.QtWidgets"])
            .output()
            .is_ok_and(|output| output.status.success());
        if !python_available {
            return None;
        }

        let root = match Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../old")
            .canonicalize()
        {
            Ok(root) => root,
            Err(error) => panic!("failed to locate repository root: {error}"),
        };
        let script = format!(
            "{PYTHON_DUMMY_PREAMBLE}\nresult = {call}\nprint(json.dumps(result, ensure_ascii=False))\n"
        );
        let output = match Command::new("python")
            .args(["-I", "-c", script.as_str()])
            .arg(root)
            .arg(payload.to_string())
            .env("PYTHONIOENCODING", "utf-8")
            .output()
        {
            Ok(output) => output,
            Err(error) => panic!("failed to run original Python: {error}"),
        };
        if !output.status.success() {
            panic!(
                "original Python failed: {}\nstderr:\n{}",
                output.status,
                String::from_utf8_lossy(&output.stderr),
            );
        }
        match serde_json::from_slice::<Value>(&output.stdout) {
            Ok(value) => Some(value),
            Err(error) => panic!(
                "original Python did not return JSON: {error}\nstdout:\n{}\nstderr:\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr),
            ),
        }
    }

    fn json_string(value: Option<Value>) -> Option<String> {
        match value {
            Some(Value::String(text)) => Some(text),
            Some(other) => panic!("expected Python JSON string, got {other}"),
            None => None,
        }
    }

    #[test]
    fn version_format() {
        assert!(is_gallery_dl_version_output("gallery-dl 1.28.0"));
        assert!(is_gallery_dl_version_output("v1.2"));
        assert!(!is_gallery_dl_version_output("1"));
        assert!(is_gallery_dl_version_output("Gallery-DL 1.0"));
        assert!(is_gallery_dl_version_output("gallery-dl   1.0"));
        assert!(is_gallery_dl_version_output("gallery-dl\t1.0"));
        assert!(is_gallery_dl_version_output("1.2-rc1"));
        assert!(is_gallery_dl_version_output("1.2."));
        for invalid in ["1", "1.", "1.2-!", "gallery-dl1.2"] {
            assert!(!is_gallery_dl_version_output(invalid), "{invalid}");
        }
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
        assert!(
            duplicate_json_keys("{\"a\":{\"x\":1},\"b\":{\"x\":2}}")
                .expect("keys")
                .is_empty()
        );
        assert_eq!(
            duplicate_json_keys("{\"a\":{\"x\":1,\"x\":2}}")
                .expect("keys")
                .len(),
            1
        );
    }

    #[test]
    fn session_config_and_version_probe_contracts() {
        assert!(validate_config("{\"extractor\":{}}").is_ok());
        assert!(validate_config("{\"x\":1,\"x\":2}").is_err());
        let session = session_data("https://example.test", "gallery-dl", None, ".");
        assert!(validate_session_data(&session).is_ok());
        assert!(check_version("definitely-not-a-real-gallery-dl").is_err());
        if Command::new("python")
            .args(["-m", "gallery_dl", "--version"])
            .output()
            .is_ok_and(|output| output.status.success())
        {
            assert!(check_version("python -m gallery_dl").is_ok());
        }
    }

    #[test]
    fn gallery_dl_config_guide_text_matches_python_verbatim() {
        let config_path = "D:/Config/gallery-dl/config.json";
        for indonesian in [false, true] {
            let payload = json!({
                "indonesian": indonesian,
                "config_path": config_path,
            });
            let Some(expected) = json_string(python_original(
                "d._gallery_dl_config_guide_text()",
                payload,
            )) else {
                return;
            };
            let actual = gallery_dl_config_guide_text(indonesian, config_path);
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn gallery_dl_config_guide_text_resolves_empty_config_path_like_python() {
        let payload = json!({
            "indonesian": false,
            "config_path": "",
        });
        let original = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            python_original("d._gallery_dl_config_guide_text()", payload)
        }));
        let original = match original {
            Ok(value) => value,
            Err(payload) => {
                let message = payload
                    .downcast_ref::<String>()
                    .map(String::as_str)
                    .or_else(|| payload.downcast_ref::<&str>().copied())
                    .unwrap_or("");
                if message.contains("PermissionError") || message.contains("Access is denied") {
                    return;
                }
                std::panic::resume_unwind(payload);
            }
        };
        let Some(expected) = json_string(original) else {
            return;
        };
        let actual = gallery_dl_config_guide_text(false, "");
        assert_eq!(actual, expected);
    }

    #[test]
    fn config_site_preset_help_text_matches_python_verbatim() {
        for indonesian in [false, true] {
            let payload = json!({"indonesian": indonesian});
            let Some(expected) = json_string(python_original(
                "d._config_site_preset_help_text()",
                payload,
            )) else {
                return;
            };
            let actual = config_site_preset_help_text(indonesian);
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn custom_site_keys_to_config_matches_python_verbatim() {
        let custom_text =
            " Foo!, BAR; pixiv\nfoo.Bar foo_bar Foo-Bar foo-Bar,, Foo!\nÜnicode Foo! ";
        let payload = json!({"custom_text": custom_text});
        let Some(expected) = python_original(
            "d._custom_site_keys_to_config(payload['custom_text'])",
            payload,
        ) else {
            return;
        };
        let actual = Value::Object(custom_site_keys_to_config(custom_text));
        assert_eq!(actual, expected);
    }

    #[test]
    fn selected_site_presets_to_config_matches_python_verbatim() {
        let scenarios = [
            json!({
                "selected_keys": ["Pixiv", " fanbox ", "HYPNOHUB", "missing", "pixiv"],
                "site_cookies": true,
                "cookies_mode": " Firefox ",
                "cookies_file": "",
            }),
            json!({
                "selected_keys": ["fanbox", "pixiv", "hypnohub"],
                "site_cookies": true,
                "cookies_mode": "chrome",
                "cookies_file": " D:/cookies/cookies.txt ",
            }),
            json!({
                "selected_keys": ["pixiv", "fanbox"],
                "site_cookies": false,
                "cookies_mode": "firefox",
                "cookies_file": "",
            }),
            json!({
                "selected_keys": ["fanbox"],
                "site_cookies": true,
                "cookies_mode": " Tidak Ada ",
                "cookies_file": "",
            }),
        ];
        for payload in scenarios {
            let selected_keys = match payload["selected_keys"].as_array() {
                Some(values) => values
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect::<Vec<_>>(),
                None => Vec::new(),
            };
            let site_cookies = payload["site_cookies"].as_bool().unwrap_or(false);
            let cookies_mode = payload["cookies_mode"].as_str().unwrap_or_default();
            let cookies_file = payload["cookies_file"].as_str().unwrap_or_default();
            let Some(expected) = python_original(
                "d._selected_site_presets_to_config(payload['selected_keys'], payload['site_cookies'], payload['cookies_mode'], payload['cookies_file'])",
                payload.clone(),
            ) else {
                return;
            };
            let actual = Value::Object(selected_site_presets_to_config(
                &selected_keys,
                site_cookies,
                cookies_mode,
                cookies_file,
            ));
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn build_gallery_dl_config_template_matches_python_verbatim() {
        let site_presets = vec![
            "pixiv".to_owned(),
            "fanbox".to_owned(),
            "hypnohub".to_owned(),
            "pixiv".to_owned(),
            "missing".to_owned(),
        ];
        let payload = json!({
            "base_dir": " D:/Rips/gallery-dl/ ",
            "archive_enabled": true,
            "archive_path": " D:/Rips/gallery-dl/archive.sqlite3 ",
            "cookies_mode": " Firefox ",
            "cookies_file": "",
            "sleep_request": "1.0-2.0",
            "sleep_429": "60-180",
            "retries": 5,
            "timeout": 30,
            "windows_safe": true,
            "metadata_json": true,
            "filename": " {id}_{num}.{extension} ",
            "directory_text": " {category} ; {subcategory};{user[id]} ",
            "skip_value": "abort:5",
            "site_presets": site_presets,
            "site_cookies": true,
            "custom_sites": "foo; Foo!\nkemono;pixiv",
        });
        let Some(expected) = python_original(
            "d._build_gallery_dl_config_template(\n    payload['base_dir'], payload['archive_enabled'], payload['archive_path'],\n    payload['cookies_mode'], payload['cookies_file'], payload['sleep_request'], payload['sleep_429'],\n    payload['retries'], payload['timeout'], payload['windows_safe'], payload['metadata_json'],\n    payload['filename'], payload['directory_text'], payload['skip_value'],\n    payload['site_presets'], payload['site_cookies'], payload['custom_sites']\n)",
            payload,
        ) else {
            return;
        };
        let actual = build_gallery_dl_config_template(
            " D:/Rips/gallery-dl/ ",
            true,
            " D:/Rips/gallery-dl/archive.sqlite3 ",
            " Firefox ",
            "",
            "1.0-2.0",
            "60-180",
            5,
            30,
            true,
            true,
            " {id}_{num}.{extension} ",
            " {category} ; {subcategory};{user[id]} ",
            "abort:5",
            Some(&site_presets),
            true,
            "foo; Foo!\nkemono;pixiv",
        );
        assert_eq!(actual, expected);
    }
}
