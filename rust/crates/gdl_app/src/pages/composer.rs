//! Download Composer / Config Builder dialog (stage 1): view-model and
//! glue between the Slint dialog (`ui/composer.slint`) and the non-GUI
//! logic in `gdl_composer` (`ComposerState`, `build_composer_argv`,
//! `build_composer_config`, `config_option_definitions`, ...).
//!
//! Python source: `gallery_dl_app/composer.py` — `ComposerFlowchart`
//! (lines 1168-1335) and `ComposerMixin.open_download_composer`
//! (lines 1349-5178).  Behaviour parity notes and the stage-2 checklist
//! live in the header table at the bottom of this file.
//!
//! Architectural rules (ARCHITECTURE.md) honoured here:
//! * no shell is ever spawned — commands are argument lists built by
//!   `gdl_composer::build_composer_argv` and only previewed/queued;
//! * credentials are redacted before display (`redact_sensitive_argv`,
//!   `gdl_composer::redact_auth_config`) and only ever written into the
//!   saved config through `build_composer_config`;
//! * blocking work (file pickers, config backup/write, config reads at
//!   save-as/import boundaries) stays off the GUI thread via
//!   `crate::app::spawn_and_post`.
//!
//! Stage 1 scope: full dialog frame for every Python tab (How to use /
//! Start here, Download-or-Defaults, Options, Login & Cookies, Sites,
//! Preview + Config helper), the flowchart, real-time command/config
//! preview, Add to Queue, Save Defaults/Save As, guided recipes, the
//! login-method panels (OAuth process itself is stage 2), and a
//! read-only Site Config Studio listing driven by
//! `gdl_composer::config_option_definitions`.
//!
//! Stage 2 (W6-B2): the studio gained editor tabs hosting the four
//! structured editors (`ui/editor_*.slint` + `pages::editor_*.rs`):
//! After downloading (postprocessors), File Names & Folders (path
//! rules for `filename`/`directory`), File Types (content filter for
//! `file-filter`) and Structured Value (per-option JSON editor).
//! Committed edits land in the studio draft
//! (`App::composer_studio_config` + removals) and reach the saved
//! config through `proposed_config`.  Still stage 2: generated
//! per-option forms for every catalog key, the full reference and
//! advanced studio tabs, the OAuth process, and bundled examples.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value};

use gdl_composer::{
    ComposerState, ConfigOptionSpec, OAUTH_SITE_CHOICES, build_composer_argv_with_config,
    build_composer_config, composer_oauth_target, config_defaults, config_option_definitions,
    redact_auth_config,
};

use slint::ComponentHandle;

use crate::app::{
    App, AppWindow, ComposerProps, ConfigValueProps, ContentFilterProps, PathRulesProps,
    PostprocessorProps, lock, refresh, spawn_and_post,
};

// ---------------------------------------------------------------------------
// Constants mirroring the Python combo-box orders (index-based glue)
// ---------------------------------------------------------------------------

/// Login methods (`auth_method` combo, Python `update_auth_method` order).
pub const AUTH_METHODS: [&str; 5] = ["none", "browser", "file", "credentials", "oauth"];
/// Job modes (`mode` combo data values, Python order).
pub const MODE_CODES: [&str; 6] = [
    "download",
    "simulate",
    "urls",
    "json",
    "keywords",
    "extractor",
];
/// Output archive codes (`archive_format` combo data values).
pub const ARCHIVE_FORMAT_CODES: [&str; 3] = ["none", "zip", "cbz"];
/// Browser-cookie sources (`cookies_browser` combo, Python order; the
/// Python combo has no "none" entry — "none" is modelled by the login
/// method being anything other than "browser").
pub const COOKIES_BROWSERS: [&str; 6] = ["chrome", "firefox", "edge", "brave", "chromium", "opera"];
/// Secret-option presets (`secret_key` editable combo, Python order).
pub const SECRET_KEY_PRESETS: [&str; 7] = [
    "password",
    "api-key",
    "api-secret",
    "refresh-token",
    "access-token",
    "client-id",
    "client-secret",
];
/// Extra secret-option values (`extra_auth_key` combo; index 0 = None).
pub const EXTRA_SECRET_KEYS: [&str; 4] = ["", "api-secret", "client-secret", "access-token-secret"];
/// Sites picked by the "Common" button (Python `select_common`).
pub const COMMON_SITES: [&str; 7] = [
    "pixiv",
    "twitter",
    "instagram",
    "reddit",
    "deviantart",
    "danbooru",
    "gelbooru",
];

/// Composer tab indices (same in both modes). Options/Sites/Preview
/// are navigated from Slint in stage 1; the constants document the
/// shared index scheme for stage-2 deep links.
pub const TAB_FIRST: i32 = 0;
pub const TAB_DOWNLOAD: i32 = 1;
#[allow(dead_code)]
pub const TAB_OPTIONS: i32 = 2;
pub const TAB_AUTH: i32 = 3;
#[allow(dead_code)]
pub const TAB_SITES: i32 = 4;
#[allow(dead_code)]
pub const TAB_PREVIEW: i32 = 5;

/// Starter shared options shown first in Site Config Studio
/// (Python `_STARTER_SHARED_OPTIONS`).
const STARTER_SHARED_OPTIONS: [&str; 5] = [
    "base-directory",
    "filename",
    "archive",
    "retries",
    "timeout",
];
/// Starter site options (Python `_STARTER_SITE_OPTIONS`).
const STARTER_SITE_OPTIONS: [&str; 14] = [
    "include",
    "original",
    "quality",
    "videos",
    "replies",
    "comments",
    "metadata",
    "tags",
    "ugoira",
    "pinned",
    "previews",
    "embeds",
    "max-posts",
    "limit",
];

fn tr(indonesian: bool, en: &str, id: &str) -> String {
    if indonesian {
        id.to_owned()
    } else {
        en.to_owned()
    }
}

/// Clamp an index into `0..len` (combo glue must never panic on stale UI).
pub fn bounded_index(index: i32, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    index.clamp(0, len.saturating_sub(1) as i32) as usize
}

pub fn auth_method_code(index: i32) -> &'static str {
    AUTH_METHODS[bounded_index(index, AUTH_METHODS.len())]
}

pub fn mode_code(index: i32) -> &'static str {
    MODE_CODES[bounded_index(index, MODE_CODES.len())]
}

pub fn archive_format_code(index: i32) -> &'static str {
    ARCHIVE_FORMAT_CODES[bounded_index(index, ARCHIVE_FORMAT_CODES.len())]
}

pub fn cookies_browser_code(index: i32) -> &'static str {
    COOKIES_BROWSERS[bounded_index(index, COOKIES_BROWSERS.len())]
}

fn index_of(list: &[&str], value: &str) -> i32 {
    list.iter()
        .position(|item| item.eq_ignore_ascii_case(value))
        .map_or(0, |position| position as i32)
}

/// Python `_bounded_int`: tolerant clamp of a JSON value into a range.
pub fn bounded_int(value: &Value, minimum: i64, maximum: i64) -> i64 {
    let number = match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse::<f64>().ok(),
        Value::Bool(flag) => Some(if *flag { 1.0 } else { 0.0 }),
        _ => None,
    };
    match number {
        Some(number) if number.is_finite() => (number as i64).clamp(minimum, maximum),
        _ => minimum,
    }
}

fn value_to_string(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(flag) => if *flag { "true" } else { "false" }.to_owned(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn bool_value(value: Option<&Value>, fallback: bool) -> bool {
    match value {
        Some(Value::Bool(flag)) => *flag,
        Some(Value::String(text)) => gdl_core::safe_bool(Some(text), fallback),
        _ => fallback,
    }
}

// ---------------------------------------------------------------------------
// View model
// ---------------------------------------------------------------------------

/// Everything the dialog needs beyond the raw `ComposerState`: the
/// selected login method (Python derives browser/file/credential fields
/// from it in `current_state`), the credential acknowledgment checkbox,
/// preset-site selection, and the cached active config the proposed
/// config is merged into.
#[derive(Clone, Debug)]
pub struct ComposerViewModel {
    pub state: ComposerState,
    pub auth_method: String,
    pub credential_ack: bool,
    pub config_only: bool,
    pub selected_sites: BTreeSet<String>,
    pub custom_sites: String,
    pub existing: Value,
    pub config_error: Option<String>,
    /// Snapshot taken right after loaded defaults were applied; used for
    /// the `apply_config_delta` preservation step (Python `loaded_state`).
    pub loaded_state: Option<ComposerState>,
    /// Browser chosen in the main-window Cookies combo (recipe "Logged-in").
    pub gui_browser: String,
    /// Site Config Studio draft overlay (stage 2): `extractor.<site>.…`
    /// edits from the structured editors, merged over the proposed
    /// config at preview/save time.
    pub studio_config: Value,
    /// Studio draft deletions (config paths such as
    /// `extractor.<site>.postprocessors`) applied before the overlay.
    pub studio_removals: Vec<Vec<String>>,
}

/// Python `current_state()` directory text splitting (`[;\n]+`).
pub fn split_directory_text(text: &str) -> Vec<String> {
    text.split([';', '\n'])
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Initial dialog state before loaded defaults are applied (Python
/// widget construction order inside `open_download_composer`).
pub fn initial_state(output_dir: &str, rail_retries: i64, app_dir: &Path) -> ComposerState {
    let destination = output_dir.trim();
    ComposerState {
        destination: if destination.is_empty() {
            "./downloads".to_owned()
        } else {
            destination.to_owned()
        },
        archive_path: app_dir
            .join("archive.sqlite3")
            .to_string_lossy()
            .into_owned(),
        retries: rail_retries.clamp(0, 99),
        timeout: 30,
        sleep_request: "1.0-2.0".to_owned(),
        sleep_429: "60-180".to_owned(),
        windows_filenames: cfg!(windows),
        ..ComposerState::default()
    }
}

/// Python `apply_loaded_defaults`: fold `config_defaults(existing)` into
/// the widget state; returns the login method the form should show.
pub fn apply_loaded_defaults(
    state: &mut ComposerState,
    existing: &Value,
    config_only: bool,
) -> String {
    let values = config_defaults(existing);
    let get = |key: &str| values.get(key);
    if config_only {
        state.destination.clear();
        state.directory.clear();
        state.filename.clear();
    }
    if let Some(destination) = get("destination")
        .map(value_to_string)
        .filter(|v| !v.is_empty())
    {
        state.destination = destination;
    }
    if config_only && let Some(Value::Array(items)) = get("directory") {
        state.directory = items.iter().map(value_to_string).collect();
    }
    state.exact_destination = config_only && bool_value(get("exact_destination"), false);
    if config_only
        && let Some(filename) = get("filename")
            .map(value_to_string)
            .filter(|v| !v.is_empty())
    {
        state.filename = filename;
    }
    state.cookies_browser = get("cookies_browser")
        .map(value_to_string)
        .unwrap_or_else(|| "none".to_owned());
    if state.cookies_browser.is_empty() {
        state.cookies_browser = "none".to_owned();
    }
    state.cookies_profile = get("cookies_profile")
        .map(value_to_string)
        .unwrap_or_default();
    state.cookies_domain = get("cookies_domain")
        .map(value_to_string)
        .unwrap_or_default();
    state.cookies_file = get("cookies_file").map(value_to_string).unwrap_or_default();
    state.cookies_update = bool_value(get("cookies_update"), true);
    state.archive_enabled = bool_value(get("archive_enabled"), false);
    if let Some(path) = get("archive_path")
        .map(value_to_string)
        .filter(|v| !v.is_empty())
    {
        state.archive_path = path;
    }
    state.retries = bounded_int(get("retries").unwrap_or(&Value::Null), 0, 99);
    state.timeout = bounded_int(get("timeout").unwrap_or(&Value::Null), 0, 999);
    state.sleep_request = get("sleep_request")
        .map(value_to_string)
        .unwrap_or_default();
    state.sleep_429 = get("sleep_429").map(value_to_string).unwrap_or_default();
    state.proxy = get("proxy").map(value_to_string).unwrap_or_default();
    state.user_agent = get("user_agent").map(value_to_string).unwrap_or_default();
    state.windows_filenames = bool_value(get("windows_filenames"), cfg!(windows));
    state.metadata_json = bool_value(get("metadata_json"), false);
    state.info_json = bool_value(get("info_json"), false);
    let format = get("archive_format")
        .map(value_to_string)
        .unwrap_or_default();
    state.archive_format = if ARCHIVE_FORMAT_CODES.contains(&format.as_str()) {
        format
    } else {
        "none".to_owned()
    };
    loaded_auth_method(&values)
}

/// Login method derived from loaded cookie values (Python
/// `apply_loaded_defaults` tail).
pub fn loaded_auth_method(values: &Value) -> String {
    let file = values
        .get("cookies_file")
        .map(value_to_string)
        .unwrap_or_default();
    let browser = values
        .get("cookies_browser")
        .map(value_to_string)
        .unwrap_or_default();
    if !file.trim().is_empty() {
        "file".to_owned()
    } else if !browser.is_empty() && browser != "none" {
        "browser".to_owned()
    } else {
        "none".to_owned()
    }
}

/// Python `apply_recipe`: optional shortcut presets by recipe index.
pub fn apply_recipe(
    index: i32,
    gui_browser: &str,
    state: &mut ComposerState,
    auth_method: &mut String,
) {
    match index {
        1 => {
            state.sleep_request = "2.0-5.0".to_owned();
            state.sleep_429 = "120-600".to_owned();
            state.retries = state.retries.max(6);
        }
        2 => {
            *auth_method = "browser".to_owned();
            let lowered = gui_browser.trim().to_lowercase();
            let preferred: &str = if lowered.is_empty() || lowered == "none" {
                "firefox"
            } else {
                &lowered
            };
            if COOKIES_BROWSERS.contains(&preferred) {
                state.cookies_browser = preferred.to_owned();
            }
        }
        3 => state.archive_enabled = true,
        4 => {
            state.metadata_json = true;
            state.info_json = true;
        }
        5 => state.mode = "keywords".to_owned(),
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Site catalog / auth-site combo (Python `populate_auth_sites`)
// ---------------------------------------------------------------------------

/// Sorted extractor catalog: installed catalog ∪ preset definitions ∪
/// `coomer` (Python `site_catalog` construction).
pub fn site_catalog() -> Vec<String> {
    let mut names: BTreeSet<String> = BTreeSet::new();
    for key in gdl_config::installed_site_catalog().keys() {
        let key = key.trim().to_lowercase();
        if !key.is_empty() {
            names.insert(key);
        }
    }
    for definition in gdl_tools::system_tools::gallery_dl_site_preset_definitions() {
        if let Some(key) = definition.get("key").and_then(Value::as_str) {
            let key = key.trim().to_lowercase();
            if !key.is_empty() {
                names.insert(key);
            }
        }
    }
    names.insert("coomer".to_owned());
    names.into_iter().collect()
}

/// Category codes offered by the login site combo for one method
/// (Python `populate_auth_sites`): OAuth gets only the OAuth sites,
/// credentials get the full catalog without Global, everything else
/// also gets Global (`""`) first.
pub fn auth_site_categories(method: &str, catalog: &[String]) -> Vec<String> {
    match method {
        "oauth" => OAUTH_SITE_CHOICES
            .iter()
            .map(|site| (*site).to_owned())
            .collect(),
        "credentials" => catalog.to_vec(),
        _ => {
            let mut categories = vec![String::new()];
            categories.extend(catalog.iter().cloned());
            categories
        }
    }
}

/// Display labels for `auth_site_categories` ("Friendly (category)").
pub fn auth_site_labels(
    categories: &[String],
    friendly_names: &BTreeMap<String, String>,
    indonesian: bool,
) -> Vec<String> {
    categories
        .iter()
        .map(|category| {
            if category.is_empty() {
                tr(indonesian, "All sites (global)", "Semua situs (global)")
            } else if let Some(friendly) = friendly_names.get(category) {
                format!("{friendly} ({category})")
            } else {
                category.clone()
            }
        })
        .collect()
}

/// Friendly preset names keyed by lowercase category.
pub fn preset_friendly_names() -> BTreeMap<String, String> {
    let mut names = BTreeMap::new();
    for definition in gdl_tools::system_tools::gallery_dl_site_preset_definitions() {
        if let (Some(key), Some(name)) = (
            definition.get("key").and_then(Value::as_str),
            definition.get("name").and_then(Value::as_str),
        ) {
            names.insert(key.trim().to_lowercase(), name.trim().to_owned());
        }
    }
    names
}

/// Preset checklist rows for the Sites tab (name + category), filtered
/// like Python `filter_sites` (search matches key or label).
pub fn site_preset_rows(search: &str, selected: &BTreeSet<String>) -> Vec<(String, String, bool)> {
    let needle = search.trim().to_lowercase();
    gdl_tools::system_tools::gallery_dl_site_preset_definitions()
        .iter()
        .filter_map(|definition| {
            let key = definition
                .get("key")
                .and_then(Value::as_str)?
                .trim()
                .to_lowercase();
            let name = definition
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(&key)
                .to_owned();
            let label = format!("{name}  ({key})");
            if !needle.is_empty()
                && !key.contains(&needle)
                && !label.to_lowercase().contains(&needle)
            {
                return None;
            }
            Some((key.clone(), label, selected.contains(&key)))
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Preview computation (Python `command_lines`, `proposed_config`,
// `describe_changes`, `refresh_preview` warning list)
// ---------------------------------------------------------------------------

/// Site preset blocks merged into the proposed config (Python
/// `selected_site_blocks`): checked presets plus custom categories.
pub fn site_blocks(
    selected: &BTreeSet<String>,
    custom_sites: &str,
    state: &ComposerState,
) -> Value {
    let selected_vec: Vec<String> = selected.iter().cloned().collect();
    let mut blocks = gdl_tools::system_tools::selected_site_presets_to_config(
        &selected_vec,
        false,
        &state.cookies_browser,
        &state.cookies_file,
    );
    for (category, block) in gdl_tools::system_tools::custom_site_keys_to_config(custom_sites) {
        let merged = match (blocks.get(&category), block.as_object()) {
            (Some(Value::Object(existing)), Some(custom)) => {
                let mut combined = existing.clone();
                for (key, value) in custom {
                    combined.insert(key.clone(), value.clone());
                }
                Value::Object(combined)
            }
            _ => block,
        };
        blocks.insert(category, merged);
    }
    Value::Object(blocks)
}

/// Recursively merge `overlay` into `base`: objects merge key by key,
/// every other value replaces.  Used for the Site Config Studio draft.
pub fn deep_merge(base: &mut Value, overlay: &Value) {
    match (base.as_object_mut(), overlay.as_object()) {
        (Some(base_map), Some(overlay_map)) => {
            for (key, value) in overlay_map {
                match base_map.get_mut(key) {
                    Some(existing) => deep_merge(existing, value),
                    None => {
                        base_map.insert(key.clone(), value.clone());
                    }
                }
            }
        }
        _ => *base = overlay.clone(),
    }
}

/// Delete a dotted config path (list of keys) from a document.
pub fn delete_config_path(config: &mut Value, path: &[String]) {
    if path.is_empty() {
        return;
    }
    let mut current = config;
    for key in &path[..path.len() - 1] {
        let Some(next) = current.get_mut(key) else {
            return;
        };
        current = next;
    }
    if let Some(map) = current.as_object_mut() {
        map.remove(&path[path.len() - 1]);
    }
}

/// Proposed merged config (Python `proposed_config`): composer fields,
/// checked-site presets, loaded-defaults delta preservation, then the
/// Site Config Studio draft (removals first, then the overlay).
pub fn proposed_config(vm: &ComposerViewModel) -> Value {
    let blocks = site_blocks(&vm.selected_sites, &vm.custom_sites, &vm.state);
    let mut data = build_composer_config(&vm.state, Some(&blocks), Some(&vm.existing));
    if vm.config_error.is_none()
        && let Some(loaded) = &vm.loaded_state
    {
        let baseline = build_composer_config(loaded, None, Some(&vm.existing));
        data = apply_delta(&vm.existing, &baseline, &data);
    }
    for path in &vm.studio_removals {
        delete_config_path(&mut data, path);
    }
    deep_merge(&mut data, &vm.studio_config);
    data
}

fn apply_delta(original: &Value, baseline: &Value, edited: &Value) -> Value {
    let (Some(original_map), Some(baseline_map), Some(edited_map)) = (
        original.as_object(),
        baseline.as_object(),
        edited.as_object(),
    ) else {
        return edited.clone();
    };
    Value::Object(gdl_config::apply_config_delta(
        original_map,
        baseline_map,
        edited_map,
    ))
}

/// Final command lines for every prepared URL (Python `command_lines`).
/// With no URLs a single URL-less preview line is produced.
pub fn command_lines(
    state: &ComposerState,
    config_path: Option<&str>,
    redacted: bool,
) -> Vec<String> {
    let targets: Vec<&str> = if state.urls.is_empty() {
        vec![""]
    } else {
        state.urls.iter().map(String::as_str).collect()
    };
    targets
        .iter()
        .map(|url| {
            let mut argv = build_composer_argv_with_config(state, url, config_path);
            if redacted {
                argv = gdl_core::redact_sensitive_argv(&argv);
            }
            argv.iter()
                .map(|part| gdl_core::quote_arg_for_preview(part))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

/// Redacted pretty JSON of the proposed config (Python Preview tab).
/// `extra_keys` are the dialog's secret-option names so their values
/// render as `<hidden>`.
pub fn redacted_config_json(vm: &ComposerViewModel) -> String {
    let proposed = proposed_config(vm);
    let extra: Vec<String> = [vm.state.secret_key.clone(), vm.state.extra_auth_key.clone()]
        .into_iter()
        .filter(|key| !key.trim().is_empty())
        .collect();
    let safe = redact_auth_config(&proposed, &extra);
    serde_json::to_string_pretty(&safe).unwrap_or_else(|_| "{}".to_owned())
}

/// Friendly option names (EN/ID) for the managed keys, copied from
/// Python `_FRIENDLY_OPTION_NAMES` (stage 1 covers the keys Composer
/// itself manages; other keys fall back like Python).
fn friendly_option_name(key: &str, indonesian: bool) -> String {
    let pair: Option<(&str, &str)> = match key {
        "base-directory" => Some(("Save files in", "Simpan file di")),
        "filename" => Some(("File name", "Nama file")),
        "archive" => Some(("Download history file", "File riwayat unduhan")),
        "retries" => Some(("Retry failed downloads", "Ulangi unduhan gagal")),
        "timeout" => Some((
            "Connection timeout (seconds)",
            "Batas waktu koneksi (detik)",
        )),
        "directory" => Some(("Subfolders", "Subfolder")),
        "proxy" => Some(("Connect through a proxy", "Hubungkan melalui proxy")),
        "user-agent" => Some(("Download speed limit", "Batas kecepatan unduhan")),
        "postprocessors" => Some(("Actions after downloading", "Tindakan setelah mengunduh")),
        "cookies" => Some(("Cookies", "Cookies")),
        "cookies-update" => Some(("Update cookies", "Perbarui cookies")),
        "username" => Some(("Username", "Username")),
        "archive-pragma" => Some(("Archive storage options", "Opsi penyimpanan arsip")),
        "path-restrict" => Some((
            "Replace restricted path characters",
            "Ganti karakter path terlarang",
        )),
        "path-replace" => Some((
            "Restricted character replacement",
            "Pengganti karakter terlarang",
        )),
        "path-strip" => Some(("Strip path endings", "Hapus akhiran path")),
        "sleep-request" => Some(("Request delay", "Jeda request")),
        "sleep-429" => Some((
            "Delay after rate limiting (429)",
            "Jeda setelah batas laju (429)",
        )),
        _ => None,
    };
    match pair {
        Some((en, id)) => tr(indonesian, en, id),
        None => {
            let mut name = key.replace('-', " ");
            if let Some(first) = name.get_mut(0..1) {
                first.make_ascii_uppercase();
            }
            name
        }
    }
}

fn path_part_text(part: &gdl_config::ConfigPathPart) -> String {
    match part {
        gdl_config::ConfigPathPart::Key(key) => key.clone(),
        gdl_config::ConfigPathPart::Index(index) => index.to_string(),
    }
}

/// "Changes explained" summary (Python `describe_changes`).
pub fn describe_changes(existing: &Value, proposed: &Value, indonesian: bool) -> String {
    let (Some(original_map), Some(updated_map)) = (existing.as_object(), proposed.as_object())
    else {
        return tr(
            indonesian,
            "No unsaved changes. Your saved config is ready to use.",
            "Tidak ada perubahan yang belum tersimpan. Config siap dipakai.",
        );
    };
    let changes = gdl_config::config_changes(original_map, updated_map, Vec::new());
    if changes.is_empty() {
        return tr(
            indonesian,
            "No unsaved changes. Your saved config is ready to use.",
            "Tidak ada perubahan yang belum tersimpan. Config siap dipakai.",
        );
    }
    let safe = redact_auth_config(proposed, &[]);
    let safe_map = safe.as_object().cloned().unwrap_or_default();
    let mut lines = vec![
        tr(
            indonesian,
            &format!("{} setting(s) will change when you save:", changes.len()),
            &format!("{} pengaturan akan berubah saat disimpan:", changes.len()),
        ),
        String::new(),
    ];
    for (path, removed) in &changes {
        let Some(last) = path.last() else {
            continue;
        };
        let key = path_part_text(last);
        let name = friendly_option_name(&key, indonesian);
        let mut section_parts: Vec<String> = path[..path.len().saturating_sub(1)]
            .iter()
            .map(path_part_text)
            .collect();
        let section = if section_parts.first().map(String::as_str) == Some("extractor") {
            section_parts.remove(0);
            if section_parts.is_empty() {
                tr(indonesian, "All websites", "Semua situs")
            } else {
                section_parts.join(".")
            }
        } else {
            section_parts.join(".")
        };
        let value = if *removed {
            tr(indonesian, "Use default", "Pakai bawaan")
        } else {
            let (raw, _) = gdl_config::config_path_value(&safe_map, path, Value::Null);
            let text = match &raw {
                Value::Bool(true) => tr(indonesian, "Enabled", "Aktif"),
                Value::Bool(false) => tr(indonesian, "Disabled", "Nonaktif"),
                Value::Object(_) | Value::Array(_) => raw.to_string(),
                other => value_to_string(other),
            };
            if text.chars().count() > 180 {
                let truncated: String = text.chars().take(177).collect();
                format!("{truncated}…")
            } else {
                text
            }
        };
        lines.push(format!("• {section} → {name}: {value}"));
    }
    lines.join("\n")
}

/// Warning lines under the Preview (Python `refresh_preview` issues).
/// `cookies_check` is the `validate_cookies_txt` message when the
/// cookies file was actually checked and rejected.
pub fn preview_warnings(
    vm: &ComposerViewModel,
    cookies_check: Option<&str>,
    indonesian: bool,
) -> Vec<String> {
    let state = &vm.state;
    let mut issues = Vec::new();
    if state.urls.is_empty() && !vm.config_only {
        issues.push(tr(
            indonesian,
            "Add at least one URL before adding to the queue.",
            "Tambahkan minimal satu URL sebelum memasukkan ke antrean.",
        ));
    }
    if vm.auth_method == "file" {
        if state.cookies_file.trim().is_empty() {
            issues.push(tr(
                indonesian,
                "Choose a valid cookies.txt file.",
                "Pilih file cookies.txt yang valid.",
            ));
        } else if let Some(message) = cookies_check {
            issues.push(format!(
                "{}{message}",
                tr(
                    indonesian,
                    "cookies.txt check: ",
                    "Pemeriksaan cookies.txt: "
                )
            ));
        }
    }
    if vm.auth_method == "credentials" {
        if state.auth_category.trim().is_empty() {
            issues.push(tr(
                indonesian,
                "Credentials require a specific site/extractor, not Global.",
                "Credential memerlukan situs/extractor tertentu, bukan Global.",
            ));
        }
        if state.secret_value.is_empty() {
            issues.push(tr(
                indonesian,
                "Enter a password, API key, or token.",
                "Masukkan password, API key, atau token.",
            ));
        }
        if !vm.credential_ack {
            issues.push(tr(
                indonesian,
                "Confirm the plain-text credential storage warning before saving.",
                "Konfirmasikan peringatan penyimpanan credential teks biasa sebelum menyimpan.",
            ));
        }
    }
    if state.archive_enabled && state.archive_path.trim().is_empty() {
        issues.push(tr(
            indonesian,
            "Archive is enabled but its path is empty.",
            "Archive aktif tetapi path-nya kosong.",
        ));
    }
    if state.exact_destination && !state.directory.is_empty() {
        issues.push(tr(
            indonesian,
            "Exact folder is enabled, so the subfolder pattern is ignored.",
            "Folder persis aktif, sehingga pola subfolder diabaikan.",
        ));
    }
    if let Some(error) = &vm.config_error {
        issues.push(format!(
            "{}{error}",
            tr(
                indonesian,
                "The active config could not be merged: ",
                "Config aktif tidak dapat digabung: "
            )
        ));
    }
    issues
}

/// Login-method help line (Python `update_auth_method` help texts).
pub fn auth_method_help(method: &str, indonesian: bool) -> String {
    match method {
        "browser" => tr(
            indonesian,
            "Recommended: log in normally in the selected browser, then let gallery-dl read that profile when the job starts.",
            "Disarankan: login seperti biasa di browser terpilih, lalu biarkan gallery-dl membaca profil tersebut saat job dimulai.",
        ),
        "file" => tr(
            indonesian,
            "Choose an exported Mozilla/Netscape cookies.txt file. JSON cookie exports are not accepted.",
            "Pilih file cookies.txt hasil ekspor dalam format Mozilla/Netscape. Ekspor cookie JSON tidak dapat digunakan.",
        ),
        "credentials" => tr(
            indonesian,
            "Select a specific site. Credentials are never placed in commands; they must be confirmed and saved to config before testing.",
            "Pilih situs tertentu. Credential tidak pernah dimasukkan ke command; data harus dikonfirmasi dan disimpan ke config sebelum pengujian.",
        ),
        "oauth" => tr(
            indonesian,
            "Start the gallery-dl OAuth helper. It opens the official authorization page in your browser.",
            "Jalankan helper OAuth gallery-dl. Proses ini membuka halaman otorisasi resmi di browser.",
        ),
        _ => tr(
            indonesian,
            "Public mode adds no authentication data.",
            "Mode publik tidak menambahkan data autentikasi.",
        ),
    }
}

// ---------------------------------------------------------------------------
// Queue / config write helpers (pure parts)
// ---------------------------------------------------------------------------

/// Validate prepared links (Python `ensure_urls`, without the embedded
/// guided Link Builder batch — stage 2). Extractor recognition uses the
/// local URL-shape check in stage 1; full extractor matching is stage 2.
pub fn ensure_urls(text: &str, indonesian: bool) -> Result<Vec<String>, String> {
    let mut validated: Vec<String> = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let target = gdl_links::validate_url_shape(line).map_err(|error| {
            format!(
                "{}{index}: {error}",
                if indonesian { "Baris " } else { "Line " },
                index = index + 1
            )
        })?;
        if !validated.contains(&target) {
            validated.push(target);
        }
    }
    if validated.is_empty() {
        return Err(tr(
            indonesian,
            "Add at least one URL.",
            "Tambahkan minimal satu URL.",
        ));
    }
    Ok(validated)
}

/// Combined main-editor text after appending command lines (Python
/// `queue_candidate`); validates the combined database parses.
pub fn queue_candidate(current: &str, lines: &[String]) -> Result<String, String> {
    let combined = lines.join("\n");
    let candidate = if current.trim().is_empty() {
        combined
    } else {
        format!("{}\n{}", current.trim_end_matches('\n'), combined)
    };
    let candidate = candidate.trim().to_owned();
    gdl_core::parse_text_database(&candidate)?;
    Ok(candidate)
}

/// Whether adding to the queue must save defaults first (Python
/// `requires_saved_config`).
pub fn requires_saved_config(vm: &ComposerViewModel) -> bool {
    vm.state.apply_to_config
        || !vm.state.secret_value.is_empty()
        || !vm.state.extra_auth_value.is_empty()
}

/// Back up (when present) and atomically write a config JSON document.
/// Returns the backup path when one was created.
pub fn write_config_text(target: &Path, text: &str) -> Result<Option<PathBuf>, String> {
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| gdl_core::redact_sensitive_text(&error.to_string()))?;
    }
    let mut backup = None;
    if target.is_file() {
        let backup_path = gdl_core::unique_path(target.with_file_name(format!(
                "{}.bak_{}",
                target
                    .file_name()
                    .map_or("config.json", |name| name.to_str().unwrap_or("config.json")),
                gdl_core::timestamp_slug()
            )));
        std::fs::copy(target, &backup_path)
            .map_err(|error| gdl_core::redact_sensitive_text(&error.to_string()))?;
        backup = Some(backup_path);
    }
    gdl_core::atomic_write_text(target, text)
        .map_err(|error| gdl_core::redact_sensitive_text(&error.to_string()))?;
    Ok(backup)
}

/// Remove managed/sensitive login keys from a config copy (Python
/// `remove_saved_auth_data` pure core). Returns the cleaned config and
/// the sorted keys that were present.
pub fn remove_saved_auth_keys(
    existing: &Value,
    category: &str,
    secret_key: &str,
    extra_key: &str,
) -> (Value, Vec<String>) {
    let mut managed: BTreeSet<String> = gdl_core::MANAGED_AUTH_KEYS
        .iter()
        .map(|key| (*key).to_owned())
        .collect();
    for key in [secret_key, extra_key] {
        if !key.trim().is_empty() {
            managed.insert(key.trim().to_owned());
        }
    }
    let extractor = existing
        .get("extractor")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let target_block: Map<String, Value> = if category.is_empty() {
        extractor.clone()
    } else {
        extractor
            .get(category)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default()
    };
    let present: Vec<String> = target_block
        .keys()
        .filter(|key| managed.contains(*key) || gdl_core::is_sensitive_option_key(key))
        .cloned()
        .collect();
    let mut cleaned = if existing.is_object() {
        existing.clone()
    } else {
        serde_json::json!({})
    };
    if cleaned
        .get("extractor")
        .and_then(Value::as_object)
        .is_none()
    {
        cleaned["extractor"] = Value::Object(Map::new());
    }
    if let Some(root) = cleaned.as_object_mut()
        && let Some(Value::Object(extractor_map)) = root.get_mut("extractor")
    {
        if category.is_empty() {
            for key in &present {
                extractor_map.remove(key);
            }
        } else if let Some(Value::Object(block)) = extractor_map.get_mut(category) {
            for key in &present {
                block.remove(key);
            }
            if block.is_empty() {
                extractor_map.remove(category);
            }
        }
    }
    let mut sorted = present;
    sorted.sort();
    (cleaned, sorted)
}

/// OAuth helper argv (Python `oauth_parts`): gallery-dl command with
/// the active config (when it exists) plus `-o extractor.input=true`
/// and the validated OAuth target. Never executed in stage 1.
pub fn oauth_argv(
    gdl_cmd: &str,
    config_path: Option<&str>,
    site: &str,
    instance: &str,
) -> Result<Vec<String>, String> {
    let target = composer_oauth_target(site, instance)?;
    let base = gdl_core::command_string_to_argv(Some(gdl_cmd));
    let mut parts: Vec<String> = Vec::new();
    if let Some(config) = config_path.filter(|path| !path.is_empty()) {
        let expanded = gdl_core::safe_expand_path(config);
        if expanded.is_file() {
            parts.push("--config".to_owned());
            parts.push(expanded.to_string_lossy().into_owned());
        }
    }
    parts.extend(["-o".to_owned(), "extractor.input=true".to_owned(), target]);
    let fallback = vec!["gallery-dl".to_owned()];
    let base_ref: &[String] = if base.is_empty() { &fallback } else { &base };
    Ok(gdl_core::insert_gallery_dl_arguments(base_ref, &parts))
}

// ---------------------------------------------------------------------------
// Site Config Studio listing (stage 1: read-only rows)
// ---------------------------------------------------------------------------

/// Filter option specs for the studio list: starter subset unless
/// searching/showing all (Python `site_form_specs` behaviour, simplified).
pub fn filter_studio_specs(
    specs: &[ConfigOptionSpec],
    search: &str,
    show_all: bool,
) -> Vec<ConfigOptionSpec> {
    let needle = search.trim().to_lowercase();
    specs
        .iter()
        .filter(|spec| {
            if !needle.is_empty() {
                return spec.key.to_lowercase().contains(&needle)
                    || spec.group.to_lowercase().contains(&needle)
                    || spec.description.to_lowercase().contains(&needle);
            }
            if show_all {
                return true;
            }
            STARTER_SHARED_OPTIONS.contains(&spec.key.as_str())
                || STARTER_SITE_OPTIONS.contains(&spec.key.as_str())
        })
        .cloned()
        .collect()
}

/// Preferred initial studio site (Python `selected_studio_site`): the
/// checked preset if present, else Instagram, else the first catalog
/// entry, else Pixiv.
pub fn preferred_studio_site(selected: &BTreeSet<String>, catalog: &[String]) -> String {
    if let Some(site) = selected
        .iter()
        .find(|site| catalog.iter().any(|name| name == *site))
    {
        return site.clone();
    }
    if catalog.iter().any(|site| site == "instagram") {
        return "instagram".to_owned();
    }
    catalog
        .first()
        .cloned()
        .unwrap_or_else(|| "pixiv".to_owned())
}

// ---------------------------------------------------------------------------
// Bundled starter examples (Start tab; Python `load_config_example`)
// ---------------------------------------------------------------------------

/// Combo labels for the bundled examples in the current language.
pub fn example_titles(indonesian: bool) -> Vec<String> {
    gdl_config::EXAMPLES
        .iter()
        .map(|example| {
            if indonesian {
                example.title.1
            } else {
                example.title.0
            }
            .to_owned()
        })
        .collect()
}

/// `(description, source)` texts for one bundled example.
pub fn example_texts(index: usize, indonesian: bool) -> (String, String) {
    match gdl_config::EXAMPLES.get(index) {
        Some(example) => (
            if indonesian {
                example.description.1
            } else {
                example.description.0
            }
            .to_owned(),
            example.source.to_owned(),
        ),
        None => (String::new(), String::new()),
    }
}

/// Parsed JSON document of one bundled example.
pub fn bundled_example(index: usize) -> Option<Value> {
    let example = gdl_config::EXAMPLES.get(index)?;
    serde_json::from_str(example.json()).ok()
}

/// Push the bundled-example combo state into the dialog properties.
pub fn sync_example_picker(window: &AppWindow) {
    let props = global(window);
    let indonesian = window.get_indonesian();
    let titles: Vec<slint::SharedString> = example_titles(indonesian)
        .iter()
        .map(|t| t.clone().into())
        .collect();
    props.set_example_model(slint::ModelRc::new(slint::VecModel::from(titles)));
    let index = bounded_index(props.get_example_index(), gdl_config::EXAMPLES.len());
    props.set_example_index(index as i32);
    let (description, source) = example_texts(index, indonesian);
    props.set_example_description(description.into());
    props.set_example_source(source.into());
}

// ---------------------------------------------------------------------------
// Site Config Studio editors (stage 2): the four structured editors
// from config_value_editor.py, content_filter_editor.py,
// path_rules_editor.py and postprocessor_editor.py, hosted as tabs of
// the studio dialog.  Committed edits land in the studio draft
// (`composer_studio_config` + `composer_studio_removals` on App) and
// reach the saved config through `proposed_config`.
// ---------------------------------------------------------------------------

/// Current studio site from the dialog combo.
fn studio_site(window: &AppWindow) -> String {
    global(window).get_studio_site_value().to_string()
}

/// Draft value for `extractor.<site>.<key>`: studio overlay first, then
/// the active config.  Returns `(value, explicit)` like Python
/// `current_config_value`.
fn draft_site_value(app: &App, site: &str, key: &str) -> (Option<Value>, bool) {
    let lookup = |root: &Value| {
        root.get("extractor")
            .and_then(|block| block.get(site))
            .and_then(|block| block.get(key))
            .cloned()
    };
    if let Some(value) = lookup(&app.composer_studio_config) {
        return (Some(value), true);
    }
    match lookup(&app.composer_existing_config) {
        Some(value) => (Some(value), true),
        None => (None, false),
    }
}

/// Record a draft deletion at `path` and drop any overlay value there.
fn record_removal(app: &mut App, path: Vec<String>) {
    if !app.composer_studio_removals.contains(&path) {
        app.composer_studio_removals.push(path.clone());
    }
    delete_config_path(&mut app.composer_studio_config, &path);
}

/// Drop a draft deletion at `path` (a fresh value replaces it).
fn clear_removal(app: &mut App, path: &[String]) {
    app.composer_studio_removals.retain(|p| p != path);
}

/// Set (or, with `None`, remove) one `extractor.<site>.<key>` draft value.
fn set_draft_value(app: &mut App, site: &str, key: &str, value: Option<Value>) {
    let path = vec!["extractor".to_owned(), site.to_owned(), key.to_owned()];
    match value {
        None => record_removal(app, path),
        Some(value) => {
            clear_removal(app, &path);
            if !app.composer_studio_config.is_object() {
                app.composer_studio_config = serde_json::json!({});
            }
            let Some(root) = app.composer_studio_config.as_object_mut() else {
                return;
            };
            let extractor = root
                .entry("extractor")
                .or_insert_with(|| Value::Object(Map::new()));
            if !extractor.is_object() {
                *extractor = Value::Object(Map::new());
            }
            let Some(extractor_map) = extractor.as_object_mut() else {
                return;
            };
            let block = extractor_map
                .entry(site.to_owned())
                .or_insert_with(|| Value::Object(Map::new()));
            if !block.is_object() {
                *block = Value::Object(Map::new());
            }
            if let Some(block_map) = block.as_object_mut() {
                block_map.insert(key.to_owned(), value);
            }
        }
    }
}

/// Active config with the studio draft folded in (editor input document).
fn merged_studio_config(app: &App) -> Value {
    let mut merged = app.composer_existing_config.clone();
    for path in &app.composer_studio_removals {
        delete_config_path(&mut merged, path);
    }
    deep_merge(&mut merged, &app.composer_studio_config);
    if !merged.is_object() {
        merged = serde_json::json!({});
    }
    merged
}

/// (Re)initialize the postprocessor editor for the studio site.
pub fn init_postprocessor_editor(window: &AppWindow, app: &mut App) {
    use crate::pages::editor_postprocessor::open_postprocessor_editor;
    let site = studio_site(window);
    let indonesian = window.get_indonesian();
    let config = merged_studio_config(app);
    let state = open_postprocessor_editor(window, site_catalog(), config, &site, indonesian);
    app.editor_postprocessor = Some(state);
}

/// (Re)initialize the path-rules editor (`filename` or `directory`).
pub fn init_path_rules_editor(window: &AppWindow, app: &mut App, kind: &str) {
    use crate::pages::editor_path_rules::{open_path_rules_editor, sync_path_rules};
    let site = studio_site(window);
    let indonesian = window.get_indonesian();
    let (value, explicit) = draft_site_value(app, &site, kind);
    let mut state =
        open_path_rules_editor(window, kind, value.as_ref(), explicit, &site, indonesian);
    global(window).set_studio_path_kind_index(if kind == "directory" { 1 } else { 0 });
    // Restore an in-progress form snapshot for this site/kind, if any
    // (Python `restore_snapshot` on pending drafts).
    let snapshot = app
        .editor_path_snapshots
        .get(&(site.clone(), kind.to_owned()))
        .cloned();
    if let Some(snapshot) = snapshot {
        state.restore_snapshot(&snapshot);
        sync_path_rules(window, &state);
    }
    app.editor_path_rules = Some(state);
}

/// (Re)initialize the content-filter editor for the site `file-filter`.
pub fn init_content_filter_editor(window: &AppWindow, app: &mut App) {
    use crate::pages::editor_content_filter::open_content_filter_editor;
    let site = studio_site(window);
    let indonesian = window.get_indonesian();
    let (value, explicit) = draft_site_value(app, &site, "file-filter");
    let view = open_content_filter_editor(window, value, explicit, indonesian);
    app.editor_content_filter = Some(view);
}

/// Option keys that get a structured value editor for `site` (Python:
/// `value_type == "json"`, a list in `allowed_types`, or a list/dict
/// current value).
pub fn structured_studio_keys(site: &str, app: &App) -> Vec<String> {
    config_option_definitions(site)
        .into_iter()
        .filter(|spec| {
            let (current, _) = draft_site_value(app, site, &spec.key);
            spec.value_type == "json"
                || spec.allowed_types.iter().any(|kind| kind == "list")
                || matches!(current, Some(Value::Array(_) | Value::Object(_)))
        })
        .map(|spec| spec.key)
        .collect()
}

/// (Re)initialize the structured value editor for the key selected in
/// the studio combo.
pub fn init_config_value_editor(window: &AppWindow, app: &mut App) {
    use crate::pages::editor_config_value::{
        ConfigValueConfigure, open_config_value_editor, sync_config_value,
    };
    let site = studio_site(window);
    let indonesian = window.get_indonesian();
    let keys = structured_studio_keys(&site, app);
    let props = global(window);
    let index = bounded_index(props.get_studio_value_key_index(), keys.len());
    let shared: Vec<slint::SharedString> = keys.iter().map(|key| key.clone().into()).collect();
    props.set_studio_value_key_model(slint::ModelRc::new(slint::VecModel::from(shared)));
    props.set_studio_value_key_index(index as i32);
    let Some(key) = keys.get(index) else {
        app.editor_config_value = None;
        app.editor_config_value_target = None;
        return;
    };
    let key = key.clone();
    let spec = config_option_definitions(&site)
        .into_iter()
        .find(|spec| spec.key == key);
    let mut state = open_config_value_editor(window, indonesian);
    if let Some(spec) = &spec {
        let mut types = spec.allowed_types.clone();
        if types.is_empty() {
            types = vec![
                if spec.default.is_object() {
                    "object"
                } else {
                    "list"
                }
                .to_owned(),
            ];
        }
        let example = gdl_composer::config_example_value(&spec.example).or_else(|| {
            if key == "extension-map" {
                Some(serde_json::json!({"jpeg": "jpg"}))
            } else {
                None
            }
        });
        state.configure(ConfigValueConfigure {
            allowed_types: types,
            string_items: spec.string_items || key == "archive-pragma" || key == "extension-map",
            item_choices: if spec.choices.is_empty() {
                spec.suggestions.clone()
            } else {
                spec.choices.clone()
            },
            hint: &spec.description,
            example,
            name_hint: if key == "extension-map" { "jpeg" } else { "" },
            value_hint: if key == "extension-map" {
                "jpg"
            } else if key == "archive-pragma" {
                "journal_mode=WAL"
            } else {
                ""
            },
            allow_default_key: key == "directory" || key == "filename",
        });
    }
    let (value, _) = draft_site_value(app, &site, &key);
    let fallback = match value {
        Some(value) => value,
        None => match &spec {
            Some(spec) if !spec.default.is_null() => spec.default.clone(),
            Some(_) => serde_json::json!({}),
            None => serde_json::json!({}),
        },
    };
    state.set_value(&fallback);
    sync_config_value(window, &state);
    app.editor_config_value = Some(state);
    app.editor_config_value_target = Some((site, key));
}

/// Initialize every studio editor for the current studio site.
pub fn init_all_studio_editors(window: &AppWindow, app: &mut App) {
    app.composer_studio_site = studio_site(window);
    init_postprocessor_editor(window, app);
    init_path_rules_editor(window, app, "filename");
    init_content_filter_editor(window, app);
    init_config_value_editor(window, app);
}

// --- ConfigValue editor events ---------------------------------------------

/// Events from the `ConfigValueProps` global (`ui-action` free).
pub enum ConfigValueEvent {
    KindSelected(i32),
    ScalarEdited(String),
    BooleanSelected(i32),
    RowSelected(i32),
    RowNameEdited(i32, String),
    RowKindSelected(i32, i32),
    RowValueEdited(i32, String),
    AddClicked,
    RemoveClicked,
    FillExampleClicked,
}

/// Apply one structured-editor event: mutate state, re-sync the global,
/// and mirror a valid value into the studio draft.
pub fn on_config_value_event(
    window: &AppWindow,
    app_arc: &Arc<Mutex<App>>,
    event: ConfigValueEvent,
) {
    use crate::pages::editor_config_value::{ROW_KINDS, sync_config_value};
    let Ok(mut app) = app_arc.lock() else {
        return;
    };
    let Some(mut state) = app.editor_config_value.clone() else {
        return;
    };
    let Some((site, key)) = app.editor_config_value_target.clone() else {
        return;
    };
    match event {
        ConfigValueEvent::KindSelected(index) => {
            state.select_kind(index.max(0) as usize);
        }
        ConfigValueEvent::ScalarEdited(text) => {
            state.raw = text;
        }
        ConfigValueEvent::BooleanSelected(index) => {
            state.boolean = index == 0;
        }
        ConfigValueEvent::RowSelected(row) => state.select_row(row),
        ConfigValueEvent::RowNameEdited(row, name) => {
            if row >= 0 {
                state.set_row_name(row as usize, &name);
            }
        }
        ConfigValueEvent::RowKindSelected(row, kind_index) => {
            if row >= 0
                && let Some(kind) = ROW_KINDS.get(kind_index.max(0) as usize)
            {
                state.set_row_kind(row as usize, kind);
            }
        }
        ConfigValueEvent::RowValueEdited(row, value) => {
            if row >= 0 {
                state.set_row_value(row as usize, &value);
            }
        }
        ConfigValueEvent::AddClicked => state.add_row("", &Value::String(String::new())),
        ConfigValueEvent::RemoveClicked => state.remove_row(),
        ConfigValueEvent::FillExampleClicked => state.fill_example(),
    }
    sync_config_value(window, &state);
    if let Ok(value) = state.value() {
        set_draft_value(&mut app, &site, &key, Some(value));
    }
    app.editor_config_value = Some(state);
    refresh_preview(window, &mut app);
}

// --- Content filter editor events ------------------------------------------

/// Events from the `ContentFilterProps` global.
pub enum ContentFilterEvent {
    ChoiceSelected(i32),
    ExtensionsEdited(String),
    ApplyClicked,
    ResetClicked,
}

/// Apply one content-filter event (Python `apply_filter` / reset wiring).
pub fn on_content_filter_event(
    window: &AppWindow,
    app_arc: &Arc<Mutex<App>>,
    event: ContentFilterEvent,
) {
    use crate::pages::editor_content_filter::{
        ContentFilterView, FilterDecision, sync_content_filter,
    };
    let Ok(mut app) = app_arc.lock() else {
        return;
    };
    let Some(mut view) = app.editor_content_filter.clone() else {
        return;
    };
    let site = studio_site(window);
    match event {
        ContentFilterEvent::ChoiceSelected(index) => {
            view.select_choice(index.max(0) as usize);
        }
        ContentFilterEvent::ExtensionsEdited(text) => view.set_extensions(&text),
        ContentFilterEvent::ApplyClicked => {
            if let Ok(decision) = view.apply() {
                match decision {
                    FilterDecision::Keep => {}
                    FilterDecision::Set(None) => {
                        set_draft_value(&mut app, &site, "file-filter", None);
                        view.value = None;
                        view.explicit = false;
                    }
                    FilterDecision::Set(Some(expression)) => {
                        set_draft_value(
                            &mut app,
                            &site,
                            "file-filter",
                            Some(Value::String(expression.clone())),
                        );
                        view.value = Some(Value::String(expression));
                        view.explicit = true;
                    }
                }
            }
        }
        ContentFilterEvent::ResetClicked => {
            set_draft_value(&mut app, &site, "file-filter", None);
            view = ContentFilterView::new(None, false, view.indonesian);
        }
    }
    sync_content_filter(window, &view);
    app.editor_content_filter = Some(view);
    refresh_preview(window, &mut app);
}

// --- Path rules editor events ----------------------------------------------

/// Events from the `PathRulesProps` global.
pub enum PathRulesEvent {
    RowSelected(i32),
    ConditionSelected(i32),
    ArgumentEdited(String),
    DestinationEdited(String),
    NewClicked,
    UpClicked,
    DownClicked,
    RemoveClicked,
    UpdateClicked,
    DiscardClicked,
    ExampleClicked,
    ResetClicked,
}

/// Fold one path-rules change into the draft.  In-progress form
/// snapshots (`path_rule_form`) stay in the editor state only; Python
/// parses them at apply time.
fn apply_path_change(
    app: &mut App,
    site: &str,
    kind: &str,
    change: &crate::pages::editor_path_rules::RuleChange,
) {
    if !change.remove
        && change
            .payload
            .get("path_rule_form")
            .and_then(Value::as_bool)
            == Some(true)
    {
        // In-progress form: keep the snapshot for a later restore.
        app.editor_path_snapshots
            .insert((site.to_owned(), kind.to_owned()), change.payload.clone());
        return;
    }
    app.editor_path_snapshots
        .remove(&(site.to_owned(), kind.to_owned()));
    set_draft_value(
        app,
        site,
        kind,
        if change.remove {
            None
        } else {
            Some(change.payload.clone())
        },
    );
}

/// Apply one path-rules event.
pub fn on_path_rules_event(window: &AppWindow, app_arc: &Arc<Mutex<App>>, event: PathRulesEvent) {
    use crate::pages::editor_path_rules::{PathRulesState, sync_path_rules};
    let Ok(mut app) = app_arc.lock() else {
        return;
    };
    let Some(mut state) = app.editor_path_rules.clone() else {
        return;
    };
    let site = state.site.clone();
    let kind = state.kind.clone();
    if matches!(event, PathRulesEvent::ResetClicked) {
        app.editor_path_snapshots
            .remove(&(site.clone(), kind.clone()));
        set_draft_value(&mut app, &site, &kind, None);
        let fresh = PathRulesState::new(&kind, None, false, &site, state.indonesian);
        sync_path_rules(window, &fresh);
        app.editor_path_rules = Some(fresh);
        refresh_preview(window, &mut app);
        return;
    }
    let change = match event {
        PathRulesEvent::RowSelected(row) => {
            state.current_row = row;
            state.select_rule()
        }
        PathRulesEvent::ConditionSelected(index) => {
            let options = state.condition_options();
            if let Some((key, _)) = options.get(index.max(0) as usize) {
                state.condition = key.clone();
            }
            state.change_condition()
        }
        PathRulesEvent::ArgumentEdited(text) => {
            state.argument = text;
            state.change_argument()
        }
        PathRulesEvent::DestinationEdited(text) => {
            state.destination = text;
            state.edit_destination()
        }
        PathRulesEvent::NewClicked => state.new_rule(),
        PathRulesEvent::UpClicked => state.move_rule(-1),
        PathRulesEvent::DownClicked => state.move_rule(1),
        PathRulesEvent::RemoveClicked => state.remove_rule(),
        PathRulesEvent::UpdateClicked => state.update_rule(),
        PathRulesEvent::DiscardClicked => Some(state.discard_edit()),
        PathRulesEvent::ExampleClicked => state.fill_example(),
        PathRulesEvent::ResetClicked => None,
    };
    if let Some(change) = &change {
        apply_path_change(&mut app, &site, &kind, change);
    }
    sync_path_rules(window, &state);
    app.editor_path_rules = Some(state);
    refresh_preview(window, &mut app);
}

// --- Postprocessor editor events -------------------------------------------

/// Events from the `PostprocessorProps` global.
pub enum PostprocessorEvent {
    SiteSelected(i32),
    TaskSelected(i32),
    AddClicked,
    ActionSelected(i32),
    UpClicked,
    DownClicked,
    RemoveClicked,
    ZipKeepToggled(bool),
    CompressionSelected(i32),
    ZipFilesEdited(String),
    EventSelected(i32),
    FilenameEdited(String),
    TitleFilenameClicked,
    IndentStyleSelected(i32),
    IndentChanged(i32),
    AsciiToggled(bool),
    LocationBrowse,
    DirectoryEdited(String),
    ContentEdited(String),
    AnimationFormatSelected(i32),
    AnimationKeepToggled(bool),
    DateEdited(String),
    AdvancedClicked,
    UseDefaultClicked,
}

/// Fold postprocessor changes into the studio draft.
fn apply_postprocessor_changes(
    window: &AppWindow,
    app: &mut App,
    changes: &[crate::pages::editor_postprocessor::PostprocessorChange],
    state_config: &Value,
) {
    use crate::pages::editor_postprocessor::{
        PostprocessorChange, actions_by_event, apply_change, postprocessor_actions,
    };
    let path_for = |site: &str| {
        let mut path = vec!["extractor".to_owned()];
        if !site.is_empty() {
            path.push(site.to_owned());
        }
        path.push("postprocessors".to_owned());
        path
    };
    for change in changes {
        match change {
            PostprocessorChange::Actions { site, actions } => {
                let path = path_for(site);
                if actions.is_empty() {
                    record_removal(app, path);
                } else {
                    clear_removal(app, &path);
                    apply_change(&mut app.composer_studio_config, change);
                }
            }
            PostprocessorChange::RemoveActions { site } => {
                record_removal(app, path_for(site));
            }
            PostprocessorChange::Setting { site, key, .. } => {
                let mut path = vec!["extractor".to_owned()];
                if !site.is_empty() {
                    path.push(site.clone());
                }
                path.push(key.clone());
                clear_removal(app, &path);
                apply_change(&mut app.composer_studio_config, change);
            }
            PostprocessorChange::Advanced { site, name, row } => {
                // Field edits typed before "More options" were committed
                // into the editor config; mirror them into the draft.
                let mut grouped_line = String::new();
                if let Some(config_map) = state_config.as_object()
                    && let Ok((actions, _)) = postprocessor_actions(config_map, site)
                {
                    let path = path_for(site);
                    if actions.is_empty() {
                        record_removal(app, path);
                    } else {
                        let grouped = actions_by_event(&actions, config_map);
                        if !grouped.is_empty() {
                            grouped_line = grouped
                                .iter()
                                .map(|(event, titles)| format!("{event}: {}", titles.join(", ")))
                                .collect::<Vec<_>>()
                                .join("; ");
                        }
                        clear_removal(app, &path);
                        apply_change(
                            &mut app.composer_studio_config,
                            &PostprocessorChange::Actions {
                                site: site.clone(),
                                actions,
                            },
                        );
                    }
                }
                let indonesian = window.get_indonesian();
                let mut message = format!(
                    "{}\n{site} / {name} / row {row}",
                    tr(
                        indonesian,
                        "The full action catalog editor is not part of this port yet; the common actions above are available.",
                        "Editor katalog tindakan lengkap belum ada di port ini; tindakan umum di atas tersedia."
                    ),
                );
                if !grouped_line.is_empty() {
                    message.push_str(&format!("\n{grouped_line}"));
                }
                show_message_at(
                    window,
                    app,
                    &tr(indonesian, "After downloading", "Setelah Mengunduh"),
                    &message,
                );
            }
        }
    }
}

/// Finish a metadata-location folder browse (background pick result).
fn finish_location_browse(window: &AppWindow, app: &mut App, picked: Option<PathBuf>) {
    use crate::pages::editor_postprocessor::sync_postprocessor;
    let Some(mut state) = app.editor_postprocessor.clone() else {
        return;
    };
    let text = picked.map(|path| path.to_string_lossy().into_owned());
    if let Some(change) = state.choose_metadata_root(text.as_deref()) {
        let config = state.config.clone();
        apply_postprocessor_changes(window, app, &[change], &config);
    }
    sync_postprocessor(window, &state);
    app.editor_postprocessor = Some(state);
    refresh_preview(window, app);
}

/// Ask for a folder on a worker thread, then finish a location browse.
fn browse_location_folder(window: &AppWindow, app_arc: &Arc<Mutex<App>>) {
    spawn_and_post(
        window,
        app_arc,
        move || rfd::FileDialog::new().pick_folder(),
        finish_location_browse,
    );
}

/// Apply one postprocessor-editor event.
pub fn on_postprocessor_event(
    window: &AppWindow,
    app_arc: &Arc<Mutex<App>>,
    event: PostprocessorEvent,
) {
    use crate::pages::editor_postprocessor::{
        PostprocessorChange, animation_format_options, sync_postprocessor,
    };
    let Ok(mut app) = app_arc.lock() else {
        return;
    };
    let Some(mut state) = app.editor_postprocessor.clone() else {
        return;
    };
    if matches!(event, PostprocessorEvent::LocationBrowse) {
        browse_location_folder(window, app_arc);
        return;
    }
    let mut changes: Vec<PostprocessorChange> = Vec::new();
    let mut push = |change: Option<PostprocessorChange>| {
        if let Some(change) = change {
            changes.push(change);
        }
    };
    match event {
        PostprocessorEvent::SiteSelected(index) => {
            changes.extend(state.select_site(index.max(0) as usize));
        }
        PostprocessorEvent::TaskSelected(index) => {
            let options = state.task_options();
            if let Some((_, key)) = options.get(index.max(0) as usize) {
                state.task = key.clone();
            }
            state.explain_task();
        }
        PostprocessorEvent::AddClicked => changes.extend(state.add_action()),
        PostprocessorEvent::ActionSelected(row) => {
            state.selected = row;
            state.select_action();
        }
        PostprocessorEvent::UpClicked => push(state.move_action(-1)),
        PostprocessorEvent::DownClicked => push(state.move_action(1)),
        PostprocessorEvent::RemoveClicked => push(state.remove_action()),
        PostprocessorEvent::ZipKeepToggled(checked) => {
            state.zip_keep = checked;
            push(state.edit_zip("keep-files"));
        }
        PostprocessorEvent::CompressionSelected(index) => {
            if let Some(key) = state.zip_compression_choices.get(index.max(0) as usize) {
                state.zip_compression = key.clone();
            }
            push(state.edit_zip("compression"));
        }
        PostprocessorEvent::ZipFilesEdited(text) => {
            state.zip_files_text = text;
            push(state.edit_zip("files"));
        }
        PostprocessorEvent::EventSelected(index) => {
            if let Some(key) = state.event_choices.get(index.max(0) as usize) {
                state.event = key.clone();
            }
            push(state.edit_metadata("event"));
        }
        PostprocessorEvent::FilenameEdited(text) => {
            state.filename = text;
            push(state.edit_metadata("filename"));
        }
        PostprocessorEvent::TitleFilenameClicked => {
            state.use_title_filename();
            push(state.edit_metadata("filename"));
        }
        PostprocessorEvent::IndentStyleSelected(index) => {
            state.indent_style = ["spaces", "tabs", "custom"][bounded_index(index, 3)].to_owned();
            push(state.edit_metadata("indent-style"));
        }
        PostprocessorEvent::IndentChanged(value) => {
            state.indent = value;
            push(state.edit_metadata("indent"));
        }
        PostprocessorEvent::AsciiToggled(checked) => {
            state.ascii = checked;
            push(state.edit_metadata("ascii"));
        }
        PostprocessorEvent::LocationBrowse => {}
        PostprocessorEvent::DirectoryEdited(text) => {
            state.directory = text;
            push(state.edit_metadata("directory"));
        }
        PostprocessorEvent::ContentEdited(text) => {
            state.content = text;
            push(state.edit_metadata("content"));
        }
        PostprocessorEvent::AnimationFormatSelected(index) => {
            let keys: Vec<String> = animation_format_options(state.indonesian)
                .into_iter()
                .map(|(key, _)| key)
                .collect();
            if let Some(key) = keys.get(index.max(0) as usize) {
                state.animation_format = key.clone();
            }
            push(state.edit_animation("format"));
        }
        PostprocessorEvent::AnimationKeepToggled(checked) => {
            state.animation_keep = checked;
            push(state.edit_animation("keep-files"));
        }
        PostprocessorEvent::DateEdited(text) => {
            state.date_value = text.clone();
            push(state.edit_date(&text));
        }
        PostprocessorEvent::AdvancedClicked => push(state.open_advanced()),
        PostprocessorEvent::UseDefaultClicked => changes.push(state.use_default()),
    }
    let config = state.config.clone();
    apply_postprocessor_changes(window, &mut app, &changes, &config);
    sync_postprocessor(window, &state);
    app.editor_postprocessor = Some(state);
    refresh_preview(window, &mut app);
}

// --- Callback registration ---------------------------------------------------

/// Register every structured-editor global callback on the window.
/// Called once from `run_gui` (see `crate::app`).
pub fn register_editor_callbacks(window: &AppWindow, app_arc: &Arc<Mutex<App>>) {
    {
        let props = window.global::<ConfigValueProps>();
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_kind_selected(move |index| {
            if let Some(window) = weak.upgrade() {
                on_config_value_event(&window, &app_cb, ConfigValueEvent::KindSelected(index));
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_scalar_edited(move |text| {
            if let Some(window) = weak.upgrade() {
                on_config_value_event(
                    &window,
                    &app_cb,
                    ConfigValueEvent::ScalarEdited(text.to_string()),
                );
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_boolean_selected(move |index| {
            if let Some(window) = weak.upgrade() {
                on_config_value_event(&window, &app_cb, ConfigValueEvent::BooleanSelected(index));
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_row_selected(move |row| {
            if let Some(window) = weak.upgrade() {
                on_config_value_event(&window, &app_cb, ConfigValueEvent::RowSelected(row));
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_row_name_edited(move |row, text| {
            if let Some(window) = weak.upgrade() {
                on_config_value_event(
                    &window,
                    &app_cb,
                    ConfigValueEvent::RowNameEdited(row, text.to_string()),
                );
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_row_kind_selected(move |row, kind_index| {
            if let Some(window) = weak.upgrade() {
                on_config_value_event(
                    &window,
                    &app_cb,
                    ConfigValueEvent::RowKindSelected(row, kind_index),
                );
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_row_value_edited(move |row, text| {
            if let Some(window) = weak.upgrade() {
                on_config_value_event(
                    &window,
                    &app_cb,
                    ConfigValueEvent::RowValueEdited(row, text.to_string()),
                );
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_add_clicked(move || {
            if let Some(window) = weak.upgrade() {
                on_config_value_event(&window, &app_cb, ConfigValueEvent::AddClicked);
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_remove_clicked(move || {
            if let Some(window) = weak.upgrade() {
                on_config_value_event(&window, &app_cb, ConfigValueEvent::RemoveClicked);
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_fill_example_clicked(move || {
            if let Some(window) = weak.upgrade() {
                on_config_value_event(&window, &app_cb, ConfigValueEvent::FillExampleClicked);
            }
        });
    }
    {
        let props = window.global::<ContentFilterProps>();
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_choice_selected(move |index| {
            if let Some(window) = weak.upgrade() {
                on_content_filter_event(
                    &window,
                    &app_cb,
                    ContentFilterEvent::ChoiceSelected(index),
                );
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_extensions_edited(move |text| {
            if let Some(window) = weak.upgrade() {
                on_content_filter_event(
                    &window,
                    &app_cb,
                    ContentFilterEvent::ExtensionsEdited(text.to_string()),
                );
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_apply_clicked(move || {
            if let Some(window) = weak.upgrade() {
                on_content_filter_event(&window, &app_cb, ContentFilterEvent::ApplyClicked);
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_reset_clicked(move || {
            if let Some(window) = weak.upgrade() {
                on_content_filter_event(&window, &app_cb, ContentFilterEvent::ResetClicked);
            }
        });
    }
    {
        let props = window.global::<PathRulesProps>();
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_row_selected(move |row| {
            if let Some(window) = weak.upgrade() {
                on_path_rules_event(&window, &app_cb, PathRulesEvent::RowSelected(row));
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_condition_selected(move |index| {
            if let Some(window) = weak.upgrade() {
                on_path_rules_event(&window, &app_cb, PathRulesEvent::ConditionSelected(index));
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_argument_edited(move |text| {
            if let Some(window) = weak.upgrade() {
                on_path_rules_event(
                    &window,
                    &app_cb,
                    PathRulesEvent::ArgumentEdited(text.to_string()),
                );
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_destination_edited(move |text| {
            if let Some(window) = weak.upgrade() {
                on_path_rules_event(
                    &window,
                    &app_cb,
                    PathRulesEvent::DestinationEdited(text.to_string()),
                );
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_new_clicked(move || {
            if let Some(window) = weak.upgrade() {
                on_path_rules_event(&window, &app_cb, PathRulesEvent::NewClicked);
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_up_clicked(move || {
            if let Some(window) = weak.upgrade() {
                on_path_rules_event(&window, &app_cb, PathRulesEvent::UpClicked);
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_down_clicked(move || {
            if let Some(window) = weak.upgrade() {
                on_path_rules_event(&window, &app_cb, PathRulesEvent::DownClicked);
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_remove_clicked(move || {
            if let Some(window) = weak.upgrade() {
                on_path_rules_event(&window, &app_cb, PathRulesEvent::RemoveClicked);
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_update_clicked(move || {
            if let Some(window) = weak.upgrade() {
                on_path_rules_event(&window, &app_cb, PathRulesEvent::UpdateClicked);
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_discard_clicked(move || {
            if let Some(window) = weak.upgrade() {
                on_path_rules_event(&window, &app_cb, PathRulesEvent::DiscardClicked);
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_example_clicked(move || {
            if let Some(window) = weak.upgrade() {
                on_path_rules_event(&window, &app_cb, PathRulesEvent::ExampleClicked);
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_reset_clicked(move || {
            if let Some(window) = weak.upgrade() {
                on_path_rules_event(&window, &app_cb, PathRulesEvent::ResetClicked);
            }
        });
    }
    {
        let props = window.global::<PostprocessorProps>();
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_site_selected(move |index| {
            if let Some(window) = weak.upgrade() {
                on_postprocessor_event(&window, &app_cb, PostprocessorEvent::SiteSelected(index));
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_task_selected(move |index| {
            if let Some(window) = weak.upgrade() {
                on_postprocessor_event(&window, &app_cb, PostprocessorEvent::TaskSelected(index));
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_add_clicked(move || {
            if let Some(window) = weak.upgrade() {
                on_postprocessor_event(&window, &app_cb, PostprocessorEvent::AddClicked);
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_action_selected(move |row| {
            if let Some(window) = weak.upgrade() {
                on_postprocessor_event(&window, &app_cb, PostprocessorEvent::ActionSelected(row));
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_up_clicked(move || {
            if let Some(window) = weak.upgrade() {
                on_postprocessor_event(&window, &app_cb, PostprocessorEvent::UpClicked);
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_down_clicked(move || {
            if let Some(window) = weak.upgrade() {
                on_postprocessor_event(&window, &app_cb, PostprocessorEvent::DownClicked);
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_remove_clicked(move || {
            if let Some(window) = weak.upgrade() {
                on_postprocessor_event(&window, &app_cb, PostprocessorEvent::RemoveClicked);
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_zip_keep_toggled(move |checked| {
            if let Some(window) = weak.upgrade() {
                on_postprocessor_event(
                    &window,
                    &app_cb,
                    PostprocessorEvent::ZipKeepToggled(checked),
                );
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_compression_selected(move |index| {
            if let Some(window) = weak.upgrade() {
                on_postprocessor_event(
                    &window,
                    &app_cb,
                    PostprocessorEvent::CompressionSelected(index),
                );
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_zip_files_edited(move |text| {
            if let Some(window) = weak.upgrade() {
                on_postprocessor_event(
                    &window,
                    &app_cb,
                    PostprocessorEvent::ZipFilesEdited(text.to_string()),
                );
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_event_selected(move |index| {
            if let Some(window) = weak.upgrade() {
                on_postprocessor_event(&window, &app_cb, PostprocessorEvent::EventSelected(index));
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_filename_edited(move |text| {
            if let Some(window) = weak.upgrade() {
                on_postprocessor_event(
                    &window,
                    &app_cb,
                    PostprocessorEvent::FilenameEdited(text.to_string()),
                );
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_title_filename_clicked(move || {
            if let Some(window) = weak.upgrade() {
                on_postprocessor_event(&window, &app_cb, PostprocessorEvent::TitleFilenameClicked);
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_indent_style_selected(move |index| {
            if let Some(window) = weak.upgrade() {
                on_postprocessor_event(
                    &window,
                    &app_cb,
                    PostprocessorEvent::IndentStyleSelected(index),
                );
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_indent_changed(move |value| {
            if let Some(window) = weak.upgrade() {
                on_postprocessor_event(&window, &app_cb, PostprocessorEvent::IndentChanged(value));
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_ascii_toggled(move |checked| {
            if let Some(window) = weak.upgrade() {
                on_postprocessor_event(&window, &app_cb, PostprocessorEvent::AsciiToggled(checked));
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_location_selected(move |index| {
            if let Some(window) = weak.upgrade() {
                // The location combo lives in the postprocessor editor;
                // "custom" (last entry) needs the folder picker.
                let custom = {
                    let guard = app_cb.lock();
                    guard
                        .ok()
                        .and_then(|app| app.editor_postprocessor.clone())
                        .is_some_and(|state| {
                            state
                                .location_choices
                                .get(index.max(0) as usize)
                                .is_some_and(|key| key == "custom")
                        })
                };
                if custom {
                    on_postprocessor_event(&window, &app_cb, PostprocessorEvent::LocationBrowse);
                } else {
                    let _ = index;
                    // Non-custom locations replay through the stored
                    // choice index via a dedicated replay below.
                    on_postprocessor_location_selected(&window, &app_cb, index);
                }
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_location_browse_clicked(move || {
            if let Some(window) = weak.upgrade() {
                on_postprocessor_event(&window, &app_cb, PostprocessorEvent::LocationBrowse);
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_directory_edited(move |text| {
            if let Some(window) = weak.upgrade() {
                on_postprocessor_event(
                    &window,
                    &app_cb,
                    PostprocessorEvent::DirectoryEdited(text.to_string()),
                );
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_content_edited(move |text| {
            if let Some(window) = weak.upgrade() {
                on_postprocessor_event(
                    &window,
                    &app_cb,
                    PostprocessorEvent::ContentEdited(text.to_string()),
                );
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_animation_format_selected(move |index| {
            if let Some(window) = weak.upgrade() {
                on_postprocessor_event(
                    &window,
                    &app_cb,
                    PostprocessorEvent::AnimationFormatSelected(index),
                );
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_animation_keep_toggled(move |checked| {
            if let Some(window) = weak.upgrade() {
                on_postprocessor_event(
                    &window,
                    &app_cb,
                    PostprocessorEvent::AnimationKeepToggled(checked),
                );
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_date_edited(move |text| {
            if let Some(window) = weak.upgrade() {
                on_postprocessor_event(
                    &window,
                    &app_cb,
                    PostprocessorEvent::DateEdited(text.to_string()),
                );
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_advanced_clicked(move || {
            if let Some(window) = weak.upgrade() {
                on_postprocessor_event(&window, &app_cb, PostprocessorEvent::AdvancedClicked);
            }
        });
        let app_cb = Arc::clone(app_arc);
        let weak = window.as_weak();
        props.on_use_default_clicked(move || {
            if let Some(window) = weak.upgrade() {
                on_postprocessor_event(&window, &app_cb, PostprocessorEvent::UseDefaultClicked);
            }
        });
    }
}

/// Replay a non-custom metadata-location combo selection.
pub fn on_postprocessor_location_selected(
    window: &AppWindow,
    app_arc: &Arc<Mutex<App>>,
    index: i32,
) {
    use crate::pages::editor_postprocessor::sync_postprocessor;
    let Ok(mut app) = app_arc.lock() else {
        return;
    };
    let Some(mut state) = app.editor_postprocessor.clone() else {
        return;
    };
    if let Some(key) = state.location_choices.get(index.max(0) as usize) {
        state.location = key.clone();
    }
    let config = state.config.clone();
    if let Some(change) = state.change_metadata_location() {
        apply_postprocessor_changes(window, &mut app, &[change], &config);
    }
    sync_postprocessor(window, &state);
    app.editor_postprocessor = Some(state);
    refresh_preview(window, &mut app);
}

// ---------------------------------------------------------------------------
// Window glue
// ---------------------------------------------------------------------------

fn global(window: &AppWindow) -> ComposerProps<'_> {
    window.global::<ComposerProps>()
}

/// Build the view model from the dialog's global properties + cached
/// app state (Python `current_state`).
pub fn view_model_from_window(window: &AppWindow, app: &App) -> ComposerViewModel {
    let props = global(window);
    let auth_method = auth_method_code(props.get_auth_method_index()).to_owned();
    let catalog = site_catalog();
    let categories = auth_site_categories(&auth_method, &catalog);
    let auth_category = categories
        .get(bounded_index(props.get_auth_site_index(), categories.len()))
        .cloned()
        .unwrap_or_default();
    let secret_key_text = props.get_secret_key_text().to_string();
    let secret_key = if secret_key_text.trim().is_empty() {
        SECRET_KEY_PRESETS[0].to_owned()
    } else {
        secret_key_text.trim().to_owned()
    };
    let extra_key = EXTRA_SECRET_KEYS
        [bounded_index(props.get_extra_secret_index(), EXTRA_SECRET_KEYS.len())]
    .to_owned();
    let credential_mode = auth_method == "credentials";
    let browser_mode = auth_method == "browser";
    let file_text = props.get_cookies_file_text().to_string();
    let state = ComposerState {
        urls: props
            .get_urls_text()
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect(),
        apply_to_config: props.get_config_only() || props.get_scope_index() == 1,
        use_active_config: true,
        destination: props.get_destination_text().to_string(),
        exact_destination: props.get_exact_destination(),
        directory: split_directory_text(&props.get_directory_text()),
        filename: props.get_filename_text().to_string(),
        cookies_browser: if browser_mode {
            cookies_browser_code(props.get_cookies_browser_index()).to_owned()
        } else {
            "none".to_owned()
        },
        cookies_profile: if browser_mode {
            props.get_cookies_profile_text().to_string()
        } else {
            String::new()
        },
        cookies_domain: if browser_mode {
            props.get_cookies_domain_text().to_string()
        } else {
            String::new()
        },
        cookies_file: if auth_method == "file" {
            file_text.trim().to_owned()
        } else {
            String::new()
        },
        cookies_update: props.get_cookies_update(),
        auth_category: if ["browser", "file", "credentials"].contains(&auth_method.as_str()) {
            auth_category
        } else {
            String::new()
        },
        username: if credential_mode {
            props.get_username_text().to_string()
        } else {
            String::new()
        },
        secret_key: if credential_mode {
            secret_key
        } else {
            String::new()
        },
        secret_value: if credential_mode {
            props.get_secret_value_text().to_string()
        } else {
            String::new()
        },
        extra_auth_key: if credential_mode {
            extra_key.clone()
        } else {
            String::new()
        },
        extra_auth_value: if credential_mode && !extra_key.is_empty() {
            props.get_extra_secret_value_text().to_string()
        } else {
            String::new()
        },
        archive_enabled: props.get_archive_enabled(),
        archive_path: props.get_archive_path_text().to_string(),
        retries: i64::from(props.get_retries_value()),
        timeout: i64::from(props.get_timeout_value()),
        sleep_request: props.get_sleep_request_text().to_string(),
        sleep_429: props.get_sleep_429_text().to_string(),
        file_range: props.get_file_range_text().to_string(),
        date_after: props.get_date_after_text().to_string(),
        date_before: props.get_date_before_text().to_string(),
        filter_expr: props.get_filter_text().to_string(),
        proxy: props.get_proxy_text().to_string(),
        user_agent: props.get_user_agent_text().to_string(),
        mode: mode_code(props.get_mode_index()).to_owned(),
        metadata_json: props.get_metadata_json(),
        info_json: props.get_info_json(),
        archive_format: archive_format_code(props.get_archive_format_index()).to_owned(),
        windows_filenames: props.get_windows_filenames(),
        no_input: props.get_no_input(),
        extra_args: props.get_extra_args_text().to_string(),
    };
    ComposerViewModel {
        state,
        auth_method,
        credential_ack: props.get_credential_ack(),
        config_only: props.get_config_only(),
        selected_sites: app.composer_selected_sites.clone(),
        custom_sites: props.get_custom_sites_text().to_string(),
        existing: app.composer_existing_config.clone(),
        config_error: app.composer_config_error.clone(),
        loaded_state: app.composer_loaded_state.clone(),
        gui_browser: window.get_cookies_value().to_string(),
        studio_config: app.composer_studio_config.clone(),
        studio_removals: app.composer_studio_removals.clone(),
    }
}

/// Push a view model back into the dialog properties (used after
/// loading defaults / recipes / imports).
pub fn apply_to_window(window: &AppWindow, vm: &ComposerViewModel) {
    let props = global(window);
    let state = &vm.state;
    props.set_scope_index(if state.apply_to_config || vm.config_only {
        1
    } else {
        0
    });
    props.set_destination_text(state.destination.clone().into());
    props.set_exact_destination(state.exact_destination);
    props.set_directory_text(state.directory.join("; ").into());
    props.set_filename_text(state.filename.clone().into());
    props.set_cookies_profile_text(state.cookies_profile.clone().into());
    props.set_cookies_domain_text(state.cookies_domain.clone().into());
    props.set_cookies_file_text(state.cookies_file.clone().into());
    props.set_cookies_update(state.cookies_update);
    props.set_archive_enabled(state.archive_enabled);
    props.set_archive_path_text(state.archive_path.clone().into());
    props.set_retries_value(clamp_i32(state.retries, 0, 99));
    props.set_timeout_value(clamp_i32(state.timeout, 0, 999));
    props.set_sleep_request_text(state.sleep_request.clone().into());
    props.set_sleep_429_text(state.sleep_429.clone().into());
    props.set_file_range_text(state.file_range.clone().into());
    props.set_date_after_text(state.date_after.clone().into());
    props.set_date_before_text(state.date_before.clone().into());
    props.set_filter_text(state.filter_expr.clone().into());
    props.set_proxy_text(state.proxy.clone().into());
    props.set_user_agent_text(state.user_agent.clone().into());
    props.set_mode_index(index_of(&MODE_CODES, &state.mode));
    props.set_metadata_json(state.metadata_json);
    props.set_info_json(state.info_json);
    props.set_archive_format_index(index_of(&ARCHIVE_FORMAT_CODES, &state.archive_format));
    props.set_windows_filenames(state.windows_filenames);
    props.set_no_input(state.no_input);
    props.set_extra_args_text(state.extra_args.clone().into());
    let browser_index = if COOKIES_BROWSERS.contains(&state.cookies_browser.as_str()) {
        index_of(&COOKIES_BROWSERS, &state.cookies_browser)
    } else {
        index_of(&COOKIES_BROWSERS, "firefox")
    };
    props.set_cookies_browser_index(browser_index);
    props.set_auth_method_index(index_of(&AUTH_METHODS, &vm.auth_method));
    props.set_username_text(state.username.clone().into());
    if !state.secret_key.is_empty() {
        props.set_secret_key_text(state.secret_key.clone().into());
    }
    props.set_secret_value_text(state.secret_value.clone().into());
    props.set_extra_secret_index(index_of(&EXTRA_SECRET_KEYS, &state.extra_auth_key));
    props.set_extra_secret_value_text(state.extra_auth_value.clone().into());
    props.set_credential_ack(vm.credential_ack);
}

fn clamp_i32(value: i64, minimum: i32, maximum: i32) -> i32 {
    let clamped = value.clamp(i64::from(minimum), i64::from(maximum));
    clamped as i32
}

/// Rebuild the auth-site combo model for the current login method,
/// preserving the previously selected category (Python
/// `populate_auth_sites`); needs exclusive `&mut App` for the cache.
fn sync_auth_site_combo(window: &AppWindow, app: &mut App, vm: &ComposerViewModel) {
    let props = global(window);
    let catalog = site_catalog();
    let categories = auth_site_categories(&vm.auth_method, &catalog);
    let labels = auth_site_labels(
        &categories,
        &preset_friendly_names(),
        window.get_indonesian(),
    );
    // Preserve the previous selection when the method (and therefore the
    // combo list) just changed; otherwise honour the index the user just
    // picked in the combo (already reflected in `vm.state.auth_category`).
    let method_changed =
        !app.composer_auth_method.is_empty() && app.composer_auth_method != vm.auth_method;
    let preserved = if method_changed || vm.state.auth_category.is_empty() {
        app.composer_auth_category.clone()
    } else {
        vm.state.auth_category.clone()
    };
    let index = categories
        .iter()
        .position(|category| category == &preserved)
        .unwrap_or(0);
    let shared: Vec<slint::SharedString> =
        labels.iter().map(|label| label.clone().into()).collect();
    props.set_auth_site_model(slint::ModelRc::new(slint::VecModel::from(shared)));
    props.set_auth_site_index(index as i32);
    app.composer_auth_category = categories.get(index).cloned().unwrap_or_default();
    app.composer_auth_method.clone_from(&vm.auth_method);
    if vm.auth_method == "credentials" {
        props.set_scope_index(1);
    }
    if vm.auth_method == "oauth"
        && let Some(oauth_index) = OAUTH_SITE_CHOICES
            .iter()
            .position(|site| site == &app.composer_auth_category)
    {
        props.set_oauth_site_index(oauth_index as i32);
    }
}

fn sync_site_rows(window: &AppWindow, app: &App) {
    let props = global(window);
    let search = props.get_site_search_text().to_string();
    let rows: Vec<crate::app::ComposerSiteRow> =
        site_preset_rows(&search, &app.composer_selected_sites)
            .into_iter()
            .map(|(key, label, selected)| crate::app::ComposerSiteRow {
                key: key.into(),
                label: label.into(),
                selected,
            })
            .collect();
    props.set_site_model(slint::ModelRc::new(slint::VecModel::from(rows)));
}

/// Recompute and publish all Preview-tab texts (Python `refresh_preview`).
pub fn refresh_preview(window: &AppWindow, app: &mut App) {
    let vm = view_model_from_window(window, app);
    sync_auth_site_combo(window, app, &vm);
    // Re-read category-sensitive state after combo sync.
    let vm = view_model_from_window(window, app);
    let props = global(window);
    let indonesian = window.get_indonesian();
    let cookies_check = if vm.auth_method == "file" && !vm.state.cookies_file.trim().is_empty() {
        let (valid, message) = gdl_core::validate_cookies_txt(&vm.state.cookies_file);
        if valid { None } else { Some(message) }
    } else {
        None
    };
    let commands = command_lines(&vm.state, app.controller.config_path.as_deref(), true);
    props.set_command_preview_text(commands.join("\n").into());
    props.set_config_preview_text(redacted_config_json(&vm).into());
    let proposed = proposed_config(&vm);
    props.set_changes_text(describe_changes(&vm.existing, &proposed, indonesian).into());
    let warnings = preview_warnings(&vm, cookies_check.as_deref(), indonesian);
    let warnings_text = warnings
        .iter()
        .map(|issue| format!("! {issue}"))
        .collect::<Vec<_>>()
        .join("\n");
    props.set_warnings_text(warnings_text.into());
    props.set_scope_badge_text(
        if vm.state.apply_to_config {
            tr(indonesian, "SAVED DEFAULTS", "DEFAULT TERSIMPAN")
        } else {
            tr(indonesian, "JOB OVERRIDE", "OVERRIDE JOB")
        }
        .into(),
    );
    props.set_auth_help_text(auth_method_help(&vm.auth_method, indonesian).into());
    sync_site_rows(window, app);
}

/// Open the composer (Python `open_download_composer` entry, stage 1).
pub fn open_composer(window: &AppWindow, app_arc: &Arc<Mutex<App>>, config_only: bool) {
    let mut app = match app_arc.lock() {
        Ok(app) => app,
        Err(_) => return,
    };
    if app.controller.active_workers > 0 {
        window.set_message_title("Download Composer".into());
        window.set_message_text(
            "Wait for the current download to finish before changing the queue or config.".into(),
        );
        window.set_show_message(true);
        return;
    }
    let props = global(window);
    props.set_config_only(config_only);
    props.set_active_tab(if config_only { TAB_FIRST } else { TAB_DOWNLOAD });
    props.set_preview_tab(if config_only { 1 } else { 0 });
    props.set_recipe_index(0);
    props.set_mode_index(0);
    props.set_archive_format_index(0);
    props.set_secret_key_text("password".into());
    props.set_extra_secret_index(0);
    props.set_credential_ack(false);
    props.set_studio_open(false);
    props.set_studio_show_all(false);
    props.set_studio_search_text(String::new().into());
    props.set_oauth_status_text(String::new().into());
    props.set_helper_result_text(String::new().into());
    props.set_site_search_text(String::new().into());
    props.set_custom_sites_text(String::new().into());
    props.set_urls_text(String::new().into());
    app.composer_selected_sites.clear();
    app.composer_auth_category.clear();
    app.composer_auth_method.clear();

    let config_target = app
        .controller
        .config_path
        .clone()
        .filter(|path| !path.is_empty())
        .or_else(gdl_core::detect_config_path)
        .unwrap_or_else(|| {
            app.app_dir
                .join("config.json")
                .to_string_lossy()
                .into_owned()
        });
    props.set_config_path_text(config_target.clone().into());
    let (existing, error) = gdl_composer::read_json_config(Some(&config_target), false);
    app.composer_existing_config = existing.clone();
    app.composer_config_error = error;
    // Fresh studio draft + editors per dialog open (Python builds the
    // studio widgets inside `open_download_composer`).
    app.composer_studio_config = serde_json::json!({});
    app.composer_studio_removals = Vec::new();
    app.composer_studio_site = String::new();
    app.editor_config_value = None;
    app.editor_config_value_target = None;
    app.editor_content_filter = None;
    app.editor_path_rules = None;
    app.editor_path_snapshots = std::collections::BTreeMap::new();
    app.editor_postprocessor = None;
    let output_dir = window.get_output_dir_text().to_string();
    let rail_retries = i64::from(window.get_retries_value());
    let app_dir = app.app_dir.clone();
    let mut state = initial_state(&output_dir, rail_retries, &app_dir);
    let auth_method = apply_loaded_defaults(&mut state, &existing, config_only);
    let vm = ComposerViewModel {
        state,
        auth_method,
        credential_ack: false,
        config_only,
        selected_sites: BTreeSet::new(),
        custom_sites: String::new(),
        existing,
        config_error: app.composer_config_error.clone(),
        loaded_state: None,
        gui_browser: window.get_cookies_value().to_string(),
        studio_config: serde_json::json!({}),
        studio_removals: Vec::new(),
    };
    apply_to_window(window, &vm);
    sync_example_picker(window);
    app.composer_loaded_state = Some(vm.state.clone());
    refresh_preview(window, &mut app);
    app.controller.append_log("[composer] opened");
    window.set_composer_config_only(config_only);
    window.set_show_composer(true);
}

fn show_message_at(window: &AppWindow, app: &mut App, title: &str, text: &str) {
    app.controller
        .append_log(&format!("[{title}] {}", text.replace('\n', " ")));
    window.set_message_title(title.to_owned().into());
    window.set_message_text(gdl_core::redact_sensitive_text(text).into());
    window.set_show_message(true);
}

/// One-shot confirmation gate through the app's modal ConfirmState
/// (same token machine the queue controller uses). Returns `true`
/// only when the popup Confirm armed this exact follow-up request.
fn confirm_gate(app: &App, title: &str, prompt: &str) -> bool {
    lock(&app.confirm_state).request(title, prompt)
}

fn rebuild_site_model(window: &AppWindow, app: &App) {
    sync_site_rows(window, app);
}

/// Site checkbox toggle (dialog callback).
pub fn on_site_toggled(window: &AppWindow, app_arc: &Arc<Mutex<App>>, key: &str, checked: bool) {
    if let Ok(mut app) = app_arc.lock() {
        if checked {
            app.composer_selected_sites.insert(key.to_owned());
        } else {
            app.composer_selected_sites.remove(key);
        }
        rebuild_site_model(window, &app);
        refresh_preview(window, &mut app);
    }
}

fn studio_rows_for(window: &AppWindow, category: &str) -> Vec<crate::app::ComposerStudioRow> {
    let props = global(window);
    let search = props.get_studio_search_text().to_string();
    let show_all = props.get_studio_show_all();
    let specs = config_option_definitions(category);
    filter_studio_specs(&specs, &search, show_all)
        .into_iter()
        .map(|spec| crate::app::ComposerStudioRow {
            key: spec.key.clone().into(),
            group: spec.group.clone().into(),
            value_type: spec.value_type.clone().into(),
            default_text: value_to_string(&spec.default).into(),
            description: spec.description.clone().into(),
            sensitive: spec.sensitive,
            scope: spec.scope.clone().into(),
        })
        .collect()
}

fn open_studio(window: &AppWindow, app: &mut App) {
    let props = global(window);
    let catalog = site_catalog();
    let preferred = preferred_studio_site(&app.composer_selected_sites, &catalog);
    let shared: Vec<slint::SharedString> = catalog.iter().map(|site| site.clone().into()).collect();
    props.set_studio_site_model(slint::ModelRc::new(slint::VecModel::from(shared)));
    props.set_studio_site_value(preferred.clone().into());
    let rows = studio_rows_for(window, &preferred);
    let shown = rows.len();
    props.set_studio_model(slint::ModelRc::new(slint::VecModel::from(rows)));
    let indonesian = window.get_indonesian();
    let mut status = format!(
        "{preferred}: {shown} {}",
        tr(
            indonesian,
            "setting(s) shown. Use the editor tabs to change this website's settings; edited values land in the draft and appear under Preview > Config.",
            "pengaturan ditampilkan. Pakai tab editor untuk mengubah pengaturan situs ini; nilai yang diubah masuk draft dan tampil di Pratinjau > Config."
        )
    );
    let merged = merged_studio_config(app);
    if let Some(config_map) = merged.as_object() {
        let with_actions = crate::pages::editor_postprocessor::sites_with_actions(config_map);
        if !with_actions.is_empty() {
            status.push_str(&format!(
                " {}",
                tr(
                    indonesian,
                    &format!("Saved postprocessors: {}.", with_actions.join(", ")),
                    &format!("Postprocessor tersimpan: {}.", with_actions.join(", ")),
                )
            ));
        }
    }
    props.set_studio_status_text(status.into());
    init_all_studio_editors(window, app);
    props.set_studio_open(true);
}

/// Studio site/search change (dialog callback).
pub fn on_studio_changed(window: &AppWindow, app_arc: &Arc<Mutex<App>>, site: &str) {
    let props = global(window);
    props.set_studio_site_value(site.to_owned().into());
    let rows = studio_rows_for(window, site);
    let indonesian = window.get_indonesian();
    props.set_studio_status_text(
        format!(
            "{site}: {}",
            tr(
                indonesian,
                &format!(
                    "{} setting(s) shown. Use the editor tabs to change this website's settings.",
                    rows.len()
                ),
                &format!(
                    "{} pengaturan ditampilkan. Pakai tab editor untuk mengubah pengaturan situs ini.",
                    rows.len()
                ),
            )
        )
        .into(),
    );
    props.set_studio_model(slint::ModelRc::new(slint::VecModel::from(rows)));
    // A new website reloads every editor (Python `reload` on site
    // change); search typing keeps in-progress edits untouched.
    if let Ok(mut app) = app_arc.lock()
        && app.composer_studio_site != site
    {
        init_all_studio_editors(window, &mut app);
    }
}

fn config_target_for(app: &App) -> PathBuf {
    let path = app
        .controller
        .config_path
        .clone()
        .filter(|candidate| !candidate.is_empty())
        .or_else(gdl_core::detect_config_path)
        .unwrap_or_else(|| {
            app.app_dir
                .join("config.json")
                .to_string_lossy()
                .into_owned()
        });
    gdl_core::safe_expand_path(&path)
}

/// Credential pre-save validation (Python `write_config` guards).
fn credential_save_error(vm: &ComposerViewModel, indonesian: bool) -> Option<String> {
    if !vm.state.secret_value.is_empty() || !vm.state.extra_auth_value.is_empty() {
        if vm.state.auth_category.trim().is_empty() {
            return Some(tr(
                indonesian,
                "Username/password and API credentials require a specific site/extractor.",
                "Username/password dan credential API memerlukan situs/extractor tertentu.",
            ));
        }
        if vm.state.secret_key.trim().is_empty() || vm.state.secret_value.is_empty() {
            return Some(tr(
                indonesian,
                "Enter a secret option and value.",
                "Masukkan opsi dan nilai secret.",
            ));
        }
        if !vm.credential_ack {
            return Some(tr(
                indonesian,
                "Confirm the plain-text credential storage warning before saving.",
                "Konfirmasikan peringatan penyimpanan credential teks biasa sebelum menyimpan.",
            ));
        }
    }
    None
}

/// Handle every `composer-*` UI action (see `ui/composer.slint`).
pub fn handle_composer_action(window: &AppWindow, app_arc: &Arc<Mutex<App>>, action: &str) -> bool {
    match action {
        "composer-add-queue" => {
            let Ok(mut app) = app_arc.lock() else {
                return true;
            };
            if app.controller.active_workers > 0 {
                show_message_at(
                    window,
                    &mut app,
                    "Download Composer",
                    "Wait for the current download to finish before changing the queue.",
                );
                return true;
            }
            let indonesian = window.get_indonesian();
            let props = global(window);
            let text = props.get_urls_text().to_string();
            let urls = match ensure_urls(&text, indonesian) {
                Ok(urls) => urls,
                Err(error) => {
                    show_message_at(
                        window,
                        &mut app,
                        &tr(indonesian, "Check your links", "Periksa tautan Anda"),
                        &error,
                    );
                    return true;
                }
            };
            props.set_urls_text(urls.join("\n").into());
            let mut vm = view_model_from_window(window, &app);
            vm.state.urls = urls;
            if !vm.state.cookies_file.is_empty() {
                let (valid, message) = gdl_core::validate_cookies_txt(&vm.state.cookies_file);
                if !valid {
                    props.set_active_tab(TAB_AUTH);
                    show_message_at(window, &mut app, "cookies.txt", &message);
                    return true;
                }
            }
            let lines = command_lines(&vm.state, app.controller.config_path.as_deref(), false);
            let current = window.get_commands_text().to_string();
            let candidate = match queue_candidate(&current, &lines) {
                Ok(candidate) => candidate,
                Err(error) => {
                    show_message_at(window, &mut app, "Download Composer", &error);
                    return true;
                }
            };
            if requires_saved_config(&vm) {
                let proposed = proposed_config(&vm);
                let (Some(orig_map), Some(prop_map)) =
                    (vm.existing.as_object(), proposed.as_object())
                else {
                    // Non-object configs cannot be diffed; fall through.
                    app.controller.editor_text = candidate.clone();
                    window.set_commands_text(candidate.into());
                    app.controller.rebuild_from_text();
                    app.models_dirty = true;
                    refresh(window, &mut app, true);
                    return true;
                };
                if !gdl_config::config_changes(orig_map, prop_map, Vec::new()).is_empty() {
                    let prompt = tr(
                        indonesian,
                        "These shared settings are not saved yet. Save them to the active config before adding the job?",
                        "Pengaturan bersama ini belum disimpan. Simpan ke config aktif sebelum menambahkan job?",
                    );
                    if !confirm_gate(
                        &app,
                        &tr(
                            indonesian,
                            "Save defaults first",
                            "Simpan default terlebih dahulu",
                        ),
                        &prompt,
                    ) {
                        return true;
                    }
                    // Approved: write first (below), then queue.
                    let target = config_target_for(&app);
                    let json_text = format!(
                        "{}\n",
                        serde_json::to_string_pretty(&proposed).unwrap_or_else(|_| "{}".to_owned())
                    );
                    match write_config_text(&target, &json_text) {
                        Ok(backup) => {
                            if let Some(path) = &backup {
                                app.controller.append_log(&format!(
                                    "[config] backup created: {}",
                                    path.display()
                                ));
                            }
                            app.controller.config_path =
                                Some(target.to_string_lossy().into_owned());
                            app.composer_existing_config = proposed;
                            app.composer_config_error = None;
                            app.composer_loaded_state = Some(vm.state.clone());
                        }
                        Err(error) => {
                            show_message_at(
                                window,
                                &mut app,
                                &tr(indonesian, "Save config failed", "Simpan config gagal"),
                                &error,
                            );
                            return true;
                        }
                    }
                }
            }
            app.controller.editor_text = candidate.clone();
            window.set_commands_text(candidate.into());
            app.controller.rebuild_from_text();
            app.models_dirty = true;
            app.controller.append_log(&format!(
                "[composer] appended {} job(s) to input",
                lines.len()
            ));
            refresh(window, &mut app, true);
            show_message_at(
                window,
                &mut app,
                &tr(indonesian, "Download Composer", "Perancang Download"),
                &tr(
                    indonesian,
                    &format!("Added {} job(s) to the queue input.", lines.len()),
                    &format!("{} job ditambahkan ke input antrean.", lines.len()),
                ),
            );
            window.set_show_composer(false);
            refresh_preview(window, &mut app);
        }
        "composer-copy" => {
            let Ok(mut app) = app_arc.lock() else {
                return true;
            };
            let indonesian = window.get_indonesian();
            let vm = view_model_from_window(window, &app);
            match ensure_urls(&global(window).get_urls_text(), indonesian) {
                Ok(_) => {}
                Err(error) => {
                    show_message_at(
                        window,
                        &mut app,
                        &tr(indonesian, "Check your links", "Periksa tautan Anda"),
                        &error,
                    );
                    return true;
                }
            }
            let text =
                command_lines(&vm.state, app.controller.config_path.as_deref(), true).join("\n");
            app.controller.append_log(
                "[composer] command copied (shown; clipboard unavailable in Slint port)",
            );
            show_message_at(
                window,
                &mut app,
                &tr(indonesian, "Download Composer", "Perancang Download"),
                &format!(
                    "{}\n\n{text}",
                    tr(indonesian, "Command copied.", "Command disalin.")
                ),
            );
        }
        "composer-save" => {
            let Ok(mut app) = app_arc.lock() else {
                return true;
            };
            if app.controller.active_workers > 0 {
                show_message_at(
                    window,
                    &mut app,
                    "Download Composer",
                    "Wait for the current download to finish before changing the config.",
                );
                return true;
            }
            let indonesian = window.get_indonesian();
            let vm = view_model_from_window(window, &app);
            if !vm.state.cookies_file.is_empty() {
                let (valid, message) = gdl_core::validate_cookies_txt(&vm.state.cookies_file);
                if !valid {
                    global(window).set_active_tab(TAB_AUTH);
                    show_message_at(window, &mut app, "cookies.txt", &message);
                    return true;
                }
            }
            if let Some(error) = credential_save_error(&vm, indonesian) {
                global(window).set_active_tab(TAB_AUTH);
                show_message_at(
                    window,
                    &mut app,
                    &tr(indonesian, "Save config failed", "Simpan config gagal"),
                    &error,
                );
                return true;
            }
            let target = config_target_for(&app);
            if target.is_file() {
                let prompt = tr(
                    indonesian,
                    &format!(
                        "Merge Composer settings into:\n{}\n\nUnknown options are preserved and a backup is created. Config and backup may contain login secrets in plain text. Continue?",
                        target.display()
                    ),
                    &format!(
                        "Gabungkan pengaturan Composer ke:\n{}\n\nOpsi yang tidak dikelola tetap dipertahankan dan backup dibuat. Config dan backup dapat berisi secret login dalam bentuk teks biasa. Lanjutkan?",
                        target.display()
                    ),
                );
                if !confirm_gate(
                    &app,
                    &tr(indonesian, "Update config", "Perbarui config"),
                    &prompt,
                ) {
                    return true;
                }
            }
            let proposed = proposed_config(&vm);
            let json_text = format!(
                "{}\n",
                serde_json::to_string_pretty(&proposed).unwrap_or_else(|_| "{}".to_owned())
            );
            match write_config_text(&target, &json_text) {
                Ok(backup) => {
                    if let Some(path) = &backup {
                        app.controller
                            .append_log(&format!("[config] backup created: {}", path.display()));
                    }
                    app.controller.config_path = Some(target.to_string_lossy().into_owned());
                    window.set_config_path_text(target.to_string_lossy().into_owned().into());
                    global(window)
                        .set_config_path_text(target.to_string_lossy().into_owned().into());
                    app.composer_existing_config = proposed;
                    app.composer_config_error = None;
                    app.composer_loaded_state = Some(vm.state.clone());
                    global(window).set_scope_index(1);
                    refresh_preview(window, &mut app);
                    show_message_at(
                        window,
                        &mut app,
                        "Config",
                        &tr(
                            indonesian,
                            &format!("Saved:\n{}", target.display()),
                            &format!("Tersimpan:\n{}", target.display()),
                        ),
                    );
                }
                Err(error) => {
                    show_message_at(
                        window,
                        &mut app,
                        &tr(indonesian, "Save config failed", "Simpan config gagal"),
                        &error,
                    );
                }
            }
        }
        "composer-save-as" => {
            let (target_hint, json_text) = {
                let Ok(app) = app_arc.lock() else { return true };
                let vm = view_model_from_window(window, &app);
                let proposed = proposed_config(&vm);
                (
                    config_target_for(&app),
                    format!(
                        "{}\n",
                        serde_json::to_string_pretty(&proposed).unwrap_or_else(|_| "{}".to_owned())
                    ),
                )
            };
            let hint = target_hint.to_string_lossy().into_owned();
            spawn_and_post(
                window,
                app_arc,
                move || {
                    let picked = rfd::FileDialog::new()
                        .set_title("Save gallery-dl config")
                        .set_file_name("config.json")
                        .add_filter("JSON config", &["json", "conf"])
                        .save_file();
                    match picked {
                        Some(path) => {
                            let _ = hint;
                            match write_config_text(&path, &json_text) {
                                Ok(_) => Some((path, None::<String>)),
                                Err(error) => Some((path, Some(error))),
                            }
                        }
                        None => None,
                    }
                },
                |window, app, result| {
                    let Some((path, error)) = result else { return };
                    if let Some(error) = error {
                        show_message_at(window, app, "Save config failed", &error);
                        return;
                    }
                    let target = path.to_string_lossy().into_owned();
                    app.controller.config_path = Some(target.clone());
                    window.set_config_path_text(target.clone().into());
                    global(window).set_config_path_text(target.into());
                    let (existing, load_error) = gdl_composer::read_json_config(
                        app.controller.config_path.as_deref(),
                        false,
                    );
                    app.composer_existing_config = existing;
                    app.composer_config_error = load_error;
                    refresh_preview(window, app);
                    show_message_at(
                        window,
                        app,
                        "Config",
                        &format!("Saved:\n{}", path.display()),
                    );
                },
            );
        }
        "composer-browse-folder" => {
            let start = global(window).get_destination_text().to_string();
            spawn_and_post(
                window,
                app_arc,
                move || {
                    rfd::FileDialog::new()
                        .set_title("Choose download folder")
                        .set_directory(if start.is_empty() { "." } else { &start })
                        .pick_folder()
                },
                |window, app, picked| {
                    if let Some(path) = picked {
                        global(window)
                            .set_destination_text(path.to_string_lossy().into_owned().into());
                        refresh_preview(window, app);
                    }
                },
            );
        }
        "composer-browse-cookies" => {
            spawn_and_post(
                window,
                app_arc,
                move || {
                    rfd::FileDialog::new()
                        .set_title("Choose cookies.txt")
                        .add_filter("Cookies", &["txt"])
                        .pick_file()
                },
                |window, app, picked| {
                    if let Some(path) = picked {
                        let text = path.to_string_lossy().into_owned();
                        global(window).set_cookies_file_text(text.clone().into());
                        let (_valid, message) = gdl_core::validate_cookies_txt(&text);
                        refresh_preview(window, app);
                        show_message_at(window, app, "cookies.txt", &message);
                    }
                },
            );
        }
        "composer-browse-archive" => {
            let start = global(window).get_archive_path_text().to_string();
            spawn_and_post(
                window,
                app_arc,
                move || {
                    rfd::FileDialog::new()
                        .set_title("Choose archive database")
                        .set_file_name(if start.is_empty() {
                            "archive.sqlite3"
                        } else {
                            &start
                        })
                        .add_filter("SQLite", &["sqlite3", "sqlite", "db"])
                        .save_file()
                },
                |window, app, picked| {
                    if let Some(path) = picked {
                        global(window)
                            .set_archive_path_text(path.to_string_lossy().into_owned().into());
                        refresh_preview(window, app);
                    }
                },
            );
        }
        "composer-import-config" => {
            spawn_and_post(
                window,
                app_arc,
                move || {
                    let picked = rfd::FileDialog::new()
                        .set_title("Choose a config to use as a starting point")
                        .add_filter("JSON config", &["json", "conf"])
                        .pick_file();
                    picked.map(|path| {
                        let text_path = path.to_string_lossy().into_owned();
                        gdl_composer::read_json_config(Some(&text_path), true)
                    })
                },
                |window, app, result| {
                    let Some((existing, error)) = result else {
                        return;
                    };
                    let indonesian = window.get_indonesian();
                    if let Some(error) = error {
                        show_message_at(
                            window,
                            app,
                            &tr(indonesian, "Cannot read config", "Config tidak bisa dibaca"),
                            &format!(
                                "{error}{}",
                                tr(
                                    indonesian,
                                    "\nThe current draft is unchanged.",
                                    "\nPeriksa koma dan tanda petik pada baris tersebut. Draft saat ini tetap utuh."
                                )
                            ),
                        );
                        return;
                    }
                    app.composer_existing_config = existing.clone();
                    app.composer_config_error = None;
                    app.composer_selected_sites.clear();
                    let mut state = view_model_from_window(window, app).state;
                    let config_only = global(window).get_config_only();
                    let auth_method = apply_loaded_defaults(&mut state, &existing, config_only);
                    let mut vm = view_model_from_window(window, app);
                    vm.state = state;
                    vm.auth_method = auth_method;
                    vm.existing = existing;
                    apply_to_window(window, &vm);
                    app.composer_loaded_state = Some(vm.state.clone());
                    refresh_preview(window, app);
                    show_message_at(
                        window,
                        app,
                        &tr(
                            indonesian,
                            "Config loaded as a draft",
                            "Config dimuat sebagai draft",
                        ),
                        &tr(
                            indonesian,
                            "The original values are preserved until you edit them. Choose a website to edit its settings; use Save As for a separate copy.",
                            "Nilai asli dipertahankan sampai Anda mengeditnya. Pilih situs untuk mengatur nilainya; gunakan Simpan Sebagai untuk salinan terpisah.",
                        ),
                    );
                },
            );
        }
        "composer-example-selected" => {
            sync_example_picker(window);
        }
        "composer-use-example" => {
            let Ok(mut app) = app_arc.lock() else {
                return true;
            };
            let indonesian = window.get_indonesian();
            let index = global(window).get_example_index().max(0) as usize;
            let Some(existing) = bundled_example(index) else {
                show_message_at(
                    window,
                    &mut app,
                    &tr(indonesian, "Cannot read config", "Config tidak bisa dibaca"),
                    &tr(
                        indonesian,
                        "The bundled example could not be parsed. The current draft is unchanged.",
                        "Contoh bundel tidak dapat dibaca. Draft saat ini tetap utuh.",
                    ),
                );
                return true;
            };
            // Same draft-loading flow as "Use an existing config"
            // (Python `load_config_example`), plus a fresh studio draft.
            app.composer_existing_config = existing.clone();
            app.composer_config_error = None;
            app.composer_selected_sites.clear();
            app.composer_studio_config = serde_json::json!({});
            app.composer_studio_removals = Vec::new();
            app.composer_studio_site = String::new();
            app.editor_config_value = None;
            app.editor_config_value_target = None;
            app.editor_content_filter = None;
            app.editor_path_rules = None;
            app.editor_path_snapshots = std::collections::BTreeMap::new();
            app.editor_postprocessor = None;
            let mut state = view_model_from_window(window, &app).state;
            let config_only = global(window).get_config_only();
            let auth_method = apply_loaded_defaults(&mut state, &existing, config_only);
            let mut vm = view_model_from_window(window, &app);
            vm.state = state;
            vm.auth_method = auth_method;
            vm.existing = existing;
            apply_to_window(window, &vm);
            app.composer_loaded_state = Some(vm.state.clone());
            refresh_preview(window, &mut app);
            show_message_at(
                window,
                &mut app,
                &tr(
                    indonesian,
                    "Config loaded as a draft",
                    "Config dimuat sebagai draft",
                ),
                &tr(
                    indonesian,
                    "The original values are preserved until you edit them. Choose a website to edit its settings; use Save As for a separate copy.",
                    "Nilai asli dipertahankan sampai Anda mengeditnya. Pilih situs untuk mengatur nilainya; gunakan Simpan Sebagai untuk salinan terpisah.",
                ),
            );
        }
        "composer-prepare-safe-test" => {
            let props = global(window);
            props.set_mode_index(index_of(&MODE_CODES, "simulate"));
            props.set_active_tab(TAB_DOWNLOAD);
            if let Ok(mut app) = app_arc.lock() {
                let indonesian = window.get_indonesian();
                show_message_at(
                    window,
                    &mut app,
                    &tr(indonesian, "Safe login test", "Uji login aman"),
                    &tr(
                        indonesian,
                        "Mode is now Simulate only. Add a URL, add it to the queue, then run DOWNLOAD. gallery-dl will test extraction without saving media files.",
                        "Mode sekarang Hanya simulasi. Tambahkan URL, masukkan ke antrean, lalu jalankan DOWNLOAD. gallery-dl akan menguji ekstraksi tanpa menyimpan file media.",
                    ),
                );
                refresh_preview(window, &mut app);
            }
        }
        "composer-remove-auth" => {
            let Ok(mut app) = app_arc.lock() else {
                return true;
            };
            let indonesian = window.get_indonesian();
            let vm = view_model_from_window(window, &app);
            let (cleaned, present) = remove_saved_auth_keys(
                &vm.existing,
                &vm.state.auth_category,
                &vm.state.secret_key,
                &vm.state.extra_auth_key,
            );
            if present.is_empty() {
                show_message_at(
                    window,
                    &mut app,
                    &tr(indonesian, "Saved login", "Login tersimpan"),
                    &tr(
                        indonesian,
                        "No managed login keys were found for this selection.",
                        "Tidak ditemukan key login yang dikelola untuk pilihan ini.",
                    ),
                );
                return true;
            }
            let label = if vm.state.auth_category.is_empty() {
                tr(
                    indonesian,
                    "global extractor settings",
                    "pengaturan extractor global",
                )
            } else {
                vm.state.auth_category.clone()
            };
            let prompt = tr(
                indonesian,
                &format!(
                    "Remove these keys from {label}?\n\n{}\n\nA backup will be created.",
                    present.join(", ")
                ),
                &format!(
                    "Hapus key berikut dari {label}?\n\n{}\n\nBackup akan dibuat.",
                    present.join(", ")
                ),
            );
            if !confirm_gate(
                &app,
                &tr(indonesian, "Remove saved login", "Hapus login tersimpan"),
                &prompt,
            ) {
                return true;
            }
            let target = config_target_for(&app);
            let json_text = format!(
                "{}\n",
                serde_json::to_string_pretty(&cleaned).unwrap_or_else(|_| "{}".to_owned())
            );
            match write_config_text(&target, &json_text) {
                Ok(backup) => {
                    if let Some(path) = &backup {
                        app.controller
                            .append_log(&format!("[config] backup created: {}", path.display()));
                    }
                    app.controller.config_path = Some(target.to_string_lossy().into_owned());
                    app.composer_existing_config = cleaned;
                    app.composer_config_error = None;
                    let props = global(window);
                    props.set_auth_method_index(0);
                    props.set_username_text(String::new().into());
                    props.set_secret_value_text(String::new().into());
                    props.set_extra_secret_value_text(String::new().into());
                    refresh_preview(window, &mut app);
                    show_message_at(
                        window,
                        &mut app,
                        &tr(indonesian, "Saved login removed", "Login tersimpan dihapus"),
                        &tr(
                            indonesian,
                            &format!("Updated:\n{}", target.display()),
                            &format!("Diperbarui:\n{}", target.display()),
                        ),
                    );
                }
                Err(error) => {
                    show_message_at(
                        window,
                        &mut app,
                        &tr(indonesian, "Remove login failed", "Hapus login gagal"),
                        &error,
                    );
                }
            }
        }
        "composer-common-sites" => {
            if let Ok(mut app) = app_arc.lock() {
                app.composer_selected_sites =
                    COMMON_SITES.iter().map(|site| (*site).to_owned()).collect();
                refresh_preview(window, &mut app);
            }
        }
        "composer-clear-sites" => {
            if let Ok(mut app) = app_arc.lock() {
                app.composer_selected_sites.clear();
                refresh_preview(window, &mut app);
            }
        }
        "composer-check-helper" => {
            let Ok(app) = app_arc.lock() else { return true };
            let indonesian = window.get_indonesian();
            let vm = view_model_from_window(window, &app);
            let proposed = proposed_config(&vm);
            // Python passes `dependency_status()` (name -> bool) here.
            let dependencies: Map<String, Value> = gdl_core::dependency_status()
                .into_iter()
                .map(|(name, found)| (name, Value::Bool(found)))
                .collect();
            let text = match proposed.as_object() {
                Some(map) => gdl_config::config_helper_text(map, indonesian, Some(&dependencies)),
                None => tr(
                    indonesian,
                    "The proposed config is not a JSON object.",
                    "Config yang diusulkan bukan objek JSON.",
                ),
            };
            global(window).set_helper_result_text(text.into());
        }
        "composer-open-studio" => {
            if let Ok(mut app) = app_arc.lock() {
                open_studio(window, &mut app);
            }
        }
        "composer-close-studio" => {
            global(window).set_studio_open(false);
        }
        "composer-studio-apply" => {
            // Editor edits already landed in the studio draft; closing
            // refreshes the main preview (Python `finish_site_studio`).
            global(window).set_studio_open(false);
            if let Ok(mut app) = app_arc.lock() {
                refresh_preview(window, &mut app);
                app.controller
                    .append_log("[studio] site settings applied to draft");
            }
        }
        "composer-studio-tab-postprocessor" => {
            if let Ok(mut app) = app_arc.lock() {
                init_postprocessor_editor(window, &mut app);
            }
        }
        "composer-studio-tab-paths" => {
            if let Ok(mut app) = app_arc.lock() {
                let kind = app
                    .editor_path_rules
                    .as_ref()
                    .map_or("filename", |state| state.kind.as_str())
                    .to_owned();
                init_path_rules_editor(window, &mut app, &kind);
            }
        }
        "composer-studio-path-filename" => {
            if let Ok(mut app) = app_arc.lock() {
                init_path_rules_editor(window, &mut app, "filename");
            }
        }
        "composer-studio-path-directory" => {
            if let Ok(mut app) = app_arc.lock() {
                init_path_rules_editor(window, &mut app, "directory");
            }
        }
        "composer-studio-tab-filter" => {
            if let Ok(mut app) = app_arc.lock() {
                init_content_filter_editor(window, &mut app);
            }
        }
        "composer-studio-tab-value" | "composer-studio-value-key" => {
            if let Ok(mut app) = app_arc.lock() {
                init_config_value_editor(window, &mut app);
            }
        }
        "composer-start-oauth" => {
            let Ok(mut app) = app_arc.lock() else {
                return true;
            };
            let indonesian = window.get_indonesian();
            let props = global(window);
            let site = OAUTH_SITE_CHOICES
                [bounded_index(props.get_oauth_site_index(), OAUTH_SITE_CHOICES.len())];
            let instance = props.get_oauth_instance_text().to_string();
            match oauth_argv(
                &app.controller.gdl_cmd,
                app.controller.config_path.as_deref(),
                site,
                &instance,
            ) {
                Ok(argv) => {
                    let redacted = gdl_core::redact_sensitive_argv(&argv)
                        .iter()
                        .map(|part| gdl_core::quote_arg_for_preview(part))
                        .collect::<Vec<_>>()
                        .join(" ");
                    let stage_note = tr(
                        indonesian,
                        "Process execution lands in stage 2.",
                        "Eksekusi proses tahap 2.",
                    );
                    props.set_oauth_status_text(
                        format!(
                            "{}\n\n{}\n\n{redacted}\n{stage_note}",
                            tr(indonesian, "Starting official gallery-dl OAuth flow...", "Memulai alur OAuth resmi gallery-dl..."),
                            tr(indonesian, "Your browser should open. Complete authorization there and return here.", "Browser akan terbuka. Selesaikan otorisasi di sana lalu kembali ke sini."),
                        )
                        .into(),
                    );
                    refresh_preview(window, &mut app);
                }
                Err(error) => {
                    app.controller.append_log(&format!("[OAuth] {error}"));
                    show_message_at(window, &mut app, "OAuth", &error);
                }
            }
        }
        "composer-stop-oauth" | "composer-send-oauth" => {
            let indonesian = window.get_indonesian();
            let props = global(window);
            let note = tr(
                indonesian,
                "OAuth process control lands in stage 2.",
                "Kontrol proses OAuth tahap 2.",
            );
            let current = props.get_oauth_status_text().to_string();
            props.set_oauth_status_text(format!("{current}\n{note}").into());
        }
        "composer-copy-oauth" => {
            let Ok(mut app) = app_arc.lock() else {
                return true;
            };
            let indonesian = window.get_indonesian();
            let props = global(window);
            let site = OAUTH_SITE_CHOICES
                [bounded_index(props.get_oauth_site_index(), OAUTH_SITE_CHOICES.len())];
            let instance = props.get_oauth_instance_text().to_string();
            match oauth_argv(
                &app.controller.gdl_cmd,
                app.controller.config_path.as_deref(),
                site,
                &instance,
            ) {
                Ok(argv) => {
                    let redacted = gdl_core::redact_sensitive_argv(&argv)
                        .iter()
                        .map(|part| gdl_core::quote_arg_for_preview(part))
                        .collect::<Vec<_>>()
                        .join(" ");
                    show_message_at(
                        window,
                        &mut app,
                        "OAuth",
                        &format!(
                            "{}\n\n{redacted}",
                            tr(
                                indonesian,
                                "OAuth command copied.",
                                "Command OAuth disalin."
                            )
                        ),
                    );
                }
                Err(error) => show_message_at(window, &mut app, "OAuth", &error),
            }
        }
        "composer-recipe" => {
            let Ok(mut app) = app_arc.lock() else {
                return true;
            };
            let props = global(window);
            let index = props.get_recipe_index();
            let mut vm = view_model_from_window(window, &app);
            let gui_browser = vm.gui_browser.clone();
            apply_recipe(index, &gui_browser, &mut vm.state, &mut vm.auth_method);
            if index == 2 {
                // Logged-in recipe mirrors update_auth_method("browser").
                app.composer_auth_category = vm.state.auth_category.clone();
            }
            apply_to_window(window, &vm);
            refresh_preview(window, &mut app);
        }
        _ => return false,
    }
    true
}

// ---------------------------------------------------------------------------
// Stage checklist (Python ComposerMixin -> Rust), kept honest for stage 2
// ---------------------------------------------------------------------------

/// Human-readable stage map used by the handoff checklist; every
/// Python entry point is listed exactly once.
#[allow(dead_code)]
pub const STAGE1_COVERAGE: &[(&str, &str)] = &[
    (
        "ComposerFlowchart (download mode, 7 nodes)",
        "ui/composer.slint ComposerFlowchart via Path",
    ),
    (
        "ComposerFlowchart (config mode, 4 nodes)",
        "ui/composer.slint ComposerConfigFlowchart via Path",
    ),
    (
        "open_download_composer: How to use tab",
        "implemented (guide page)",
    ),
    (
        "open_download_composer: Download tab / job card",
        "implemented (recipe, scope, URLs, active config)",
    ),
    (
        "guided LinkBuilder embed",
        "stage 2 (button opens standalone Link Builder dialog)",
    ),
    ("FILES & STORAGE card", "implemented"),
    (
        "RELIABILITY card (archive/retries/timeout/delays)",
        "implemented",
    ),
    ("Options tab", "implemented"),
    (
        "Login & Cookies: public/browser/file/credentials",
        "implemented",
    ),
    (
        "Login & Cookies: OAuth panel",
        "frame + argv preview; process stage 2",
    ),
    ("prepare_safe_test", "implemented"),
    ("remove_saved_auth_data", "implemented (confirm dialog)"),
    ("Sites tab presets + custom categories", "implemented"),
    (
        "Preview: Final command",
        "implemented (redacted, real-time)",
    ),
    (
        "Preview: Merged config + Changes explained",
        "implemented (stage-1 shows both tabs)",
    ),
    (
        "Preview: Config helper",
        "implemented via gdl_config::config_helper_text",
    ),
    (
        "Start here tab (config mode) + import existing config",
        "implemented incl. bundled starter examples picker",
    ),
    (
        "Site Config Studio",
        "stage 2: read-only option list + editor tabs (postprocessors, path rules, content filter, structured values) writing the studio draft merged by proposed_config; generated per-option forms and the full reference/advanced tabs remain stage 2",
    ),
    (
        "add_to_queue (+ save-defaults-first prompt)",
        "implemented (confirm dialog)",
    ),
    (
        "copy_commands",
        "shown in message dialog (no Slint clipboard); stage 2",
    ),
    (
        "write_config / save_active / save_as (backup + confirm)",
        "implemented",
    ),
    (
        "open_command_builder / open_config_guide_dialog aliases",
        "same dialog as ADD DOWNLOADS",
    ),
    (
        "open_config_builder",
        "CONFIG button opens config-only dialog",
    ),
];

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_vm() -> ComposerViewModel {
        ComposerViewModel {
            state: ComposerState {
                urls: vec!["https://example.com/a".to_owned()],
                destination: "./downloads".to_owned(),
                ..ComposerState::default()
            },
            auth_method: "none".to_owned(),
            credential_ack: false,
            config_only: false,
            selected_sites: BTreeSet::new(),
            custom_sites: String::new(),
            existing: json!({}),
            config_error: None,
            loaded_state: None,
            gui_browser: "none".to_owned(),
            studio_config: json!({}),
            studio_removals: Vec::new(),
        }
    }

    #[test]
    fn combo_codes_clamp_and_map() {
        assert_eq!(auth_method_code(0), "none");
        assert_eq!(auth_method_code(4), "oauth");
        assert_eq!(auth_method_code(99), "oauth");
        assert_eq!(auth_method_code(-3), "none");
        assert_eq!(mode_code(5), "extractor");
        assert_eq!(archive_format_code(1), "zip");
        assert_eq!(cookies_browser_code(2), "edge");
        assert_eq!(bounded_int(&json!(1500), 0, 999), 999);
        assert_eq!(bounded_int(&json!("abc"), 0, 99), 0);
    }

    #[test]
    fn initial_state_matches_python_widget_defaults() {
        let dir = Path::new("C:/app");
        let state = initial_state("  ", 7, dir);
        assert_eq!(state.destination, "./downloads");
        assert_eq!(state.retries, 7);
        assert_eq!(state.timeout, 30);
        assert_eq!(state.sleep_request, "1.0-2.0");
        assert_eq!(state.sleep_429, "60-180");
        assert!(state.archive_path.ends_with("archive.sqlite3"));
        assert!(state.no_input);
        assert!(state.cookies_update);
        let custom = initial_state("D:/media", 500, dir);
        assert_eq!(custom.destination, "D:/media");
        assert_eq!(custom.retries, 99);
    }

    #[test]
    fn loaded_defaults_fold_config_values() {
        let existing = json!({
            "extractor": {
                "base-directory": "D:/keep",
                "directory": ["{category}", "{subcategory}"],
                "filename": "{id}.{extension}",
                "cookies": ["firefox", "Profile1", null, null, ".x.com"],
                "archive": "D:/hist.sqlite3",
                "retries": 4,
                "timeout": 45,
                "sleep-request": "2.0",
                "proxy": "http://127.0.0.1:8080",
                "postprocessors": [{"name": "metadata"}, {"name": "zip", "extension": "cbz"}]
            }
        });
        let mut state = initial_state("./downloads", 0, Path::new("C:/app"));
        let method = apply_loaded_defaults(&mut state, &existing, true);
        assert_eq!(method, "browser");
        assert_eq!(state.destination, "D:/keep");
        assert_eq!(state.directory, ["{category}", "{subcategory}"]);
        assert_eq!(state.filename, "{id}.{extension}");
        assert_eq!(state.cookies_browser, "firefox");
        assert_eq!(state.cookies_profile, "Profile1");
        assert_eq!(state.cookies_domain, ".x.com");
        assert!(state.archive_enabled);
        assert_eq!(state.retries, 4);
        assert_eq!(state.timeout, 45);
        assert_eq!(state.proxy, "http://127.0.0.1:8080");
        assert!(state.metadata_json);
        assert_eq!(state.archive_format, "cbz");
        // Download mode must not overwrite folder fields from config_defaults
        // beyond destination (Python parity for directory/filename).
        let mut download_state = initial_state("./downloads", 0, Path::new("C:/app"));
        let _ = apply_loaded_defaults(&mut download_state, &existing, false);
        assert_eq!(download_state.filename, "");
        assert!(download_state.directory.is_empty());
    }

    #[test]
    fn loaded_auth_method_prefers_file_then_browser() {
        assert_eq!(
            loaded_auth_method(&json!({"cookies_file": "c.txt", "cookies_browser": "firefox"})),
            "file"
        );
        assert_eq!(
            loaded_auth_method(&json!({"cookies_file": "", "cookies_browser": "chrome"})),
            "browser"
        );
        assert_eq!(
            loaded_auth_method(&json!({"cookies_file": "", "cookies_browser": "none"})),
            "none"
        );
    }

    #[test]
    fn recipes_apply_python_presets() {
        let mut state = ComposerState::default();
        let mut method = "none".to_owned();
        apply_recipe(1, "none", &mut state, &mut method);
        assert_eq!(state.sleep_request, "2.0-5.0");
        assert_eq!(state.sleep_429, "120-600");
        assert_eq!(state.retries, 6);
        apply_recipe(2, "chrome", &mut state, &mut method);
        assert_eq!(method, "browser");
        assert_eq!(state.cookies_browser, "chrome");
        apply_recipe(2, "none", &mut state, &mut method);
        assert_eq!(state.cookies_browser, "firefox");
        apply_recipe(4, "none", &mut state, &mut method);
        assert!(state.metadata_json && state.info_json);
        apply_recipe(5, "none", &mut state, &mut method);
        assert_eq!(state.mode, "keywords");
        apply_recipe(0, "none", &mut state, &mut method);
        assert_eq!(state.mode, "keywords");
    }

    #[test]
    fn auth_site_categories_follow_method_rules() {
        let catalog = vec!["instagram".to_owned(), "pixiv".to_owned()];
        assert_eq!(
            auth_site_categories("oauth", &catalog),
            OAUTH_SITE_CHOICES.to_vec()
        );
        assert_eq!(auth_site_categories("credentials", &catalog), catalog);
        assert_eq!(auth_site_categories("browser", &catalog)[0], "");
        assert_eq!(auth_site_categories("none", &catalog).len(), 3);
        let friendly = BTreeMap::from([("pixiv".to_owned(), "Pixiv".to_owned())]);
        let labels = auth_site_labels(&["".to_owned(), "pixiv".to_owned()], &friendly, false);
        assert_eq!(labels[0], "All sites (global)");
        assert_eq!(labels[1], "Pixiv (pixiv)");
        assert_eq!(
            auth_site_labels(&["".to_owned()], &friendly, true)[0],
            "Semua situs (global)"
        );
    }

    #[test]
    fn command_preview_uses_real_argv_builder_and_redacts() {
        let mut vm = sample_vm();
        vm.state.destination = "D:/media".to_owned();
        vm.state.mode = "simulate".to_owned();
        vm.state.secret_key = "password".to_owned();
        let lines = command_lines(&vm.state, None, true);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].starts_with("gallery-dl"), "{}", lines[0]);
        assert!(lines[0].contains("-d"), "{}", lines[0]);
        assert!(lines[0].contains("-s"), "{}", lines[0]);
        assert!(lines[0].contains("https://example.com/a"), "{}", lines[0]);
        vm.state.urls.clear();
        let preview = command_lines(&vm.state, None, true);
        assert_eq!(preview.len(), 1);
        assert!(!preview[0].ends_with("https://example.com/a"));
    }

    #[test]
    fn proposed_config_and_redaction_hide_secrets() {
        let mut vm = sample_vm();
        vm.auth_method = "credentials".to_owned();
        vm.state.auth_category = "pixiv".to_owned();
        vm.state.username = "alice".to_owned();
        vm.state.secret_key = "password".to_owned();
        vm.state.secret_value = "hunter2".to_owned();
        let json = redacted_config_json(&vm);
        assert!(json.contains("\"base-directory\""), "{json}");
        assert!(json.contains("<hidden>"), "{json}");
        assert!(!json.contains("hunter2"), "{json}");
        let proposed = proposed_config(&vm);
        assert_eq!(proposed["extractor"]["pixiv"]["username"], "alice");
        assert_eq!(proposed["extractor"]["pixiv"]["password"], "hunter2");
    }

    #[test]
    fn describe_changes_reports_paths_and_no_change_case() {
        let mut vm = sample_vm();
        vm.state.retries = 3;
        let proposed = proposed_config(&vm);
        let text = describe_changes(&json!({}), &proposed, false);
        assert!(text.contains("will change when you save"), "{text}");
        assert!(
            text.contains("Retry failed downloads") || text.contains("Retries"),
            "{text}"
        );
        let unchanged = describe_changes(&proposed, &proposed, false);
        assert!(unchanged.contains("No unsaved changes"), "{unchanged}");
        let indonesian = describe_changes(&json!({}), &proposed, true);
        assert!(
            indonesian.contains("pengaturan akan berubah"),
            "{indonesian}"
        );
    }

    #[test]
    fn warnings_cover_url_credentials_and_archive() {
        let mut vm = sample_vm();
        vm.state.urls.clear();
        let issues = preview_warnings(&vm, None, false);
        assert!(
            issues
                .iter()
                .any(|issue| issue.contains("at least one URL")),
            "{issues:?}"
        );
        vm.auth_method = "credentials".to_owned();
        vm.state.archive_enabled = true;
        vm.state.archive_path.clear();
        let issues = preview_warnings(&vm, None, false);
        assert!(
            issues.iter().any(|issue| issue.contains("specific site")),
            "{issues:?}"
        );
        assert!(
            issues
                .iter()
                .any(|issue| issue.contains("password, API key")),
            "{issues:?}"
        );
        assert!(
            issues.iter().any(|issue| issue.contains("plain-text")),
            "{issues:?}"
        );
        assert!(
            issues
                .iter()
                .any(|issue| issue.contains("Archive is enabled")),
            "{issues:?}"
        );
        vm.auth_method = "file".to_owned();
        vm.state.cookies_file = "cookies.txt".to_owned();
        let issues = preview_warnings(&vm, Some("bad header"), false);
        assert!(
            issues
                .iter()
                .any(|issue| issue.contains("cookies.txt check: bad header")),
            "{issues:?}"
        );
    }

    #[test]
    fn ensure_urls_dedupes_and_reports_line_numbers() {
        let urls = ensure_urls(
            "https://example.com/a\n\nhttps://example.com/a\nhttps://example.com/b\n",
            false,
        )
        .expect("valid urls");
        assert_eq!(urls, ["https://example.com/a", "https://example.com/b"]);
        let error = ensure_urls("not a url", false).expect_err("invalid url must fail");
        assert!(error.starts_with("Line 1: "), "{error}");
        let error_id = ensure_urls("not a url", true).expect_err("invalid url must fail");
        assert!(error_id.starts_with("Baris 1: "), "{error_id}");
        assert!(ensure_urls("\n\n", false).is_err());
    }

    #[test]
    fn queue_candidate_appends_and_validates() {
        let candidate = queue_candidate(
            "https://example.com/old",
            &["gallery-dl https://example.com/new".to_owned()],
        )
        .expect("candidate parses as database");
        assert!(candidate.contains("example.com/old"));
        assert!(candidate.contains("example.com/new"));
        // Empty input stays empty (gdl_core parses an empty database to
        // zero jobs); ensure_urls guards the queue path against this.
        assert_eq!(queue_candidate("", &[]), Ok(String::new()));
    }

    #[test]
    fn remove_auth_keys_only_touches_managed_keys() {
        let existing = json!({
            "extractor": {
                "pixiv": {"username": "alice", "password": "secret", "tags": "original"},
                "other": 1
            }
        });
        let (cleaned, present) = remove_saved_auth_keys(&existing, "pixiv", "password", "");
        assert!(present.contains(&"username".to_owned()));
        assert!(present.contains(&"password".to_owned()));
        let block = &cleaned["extractor"]["pixiv"];
        assert!(block.get("password").is_none());
        assert_eq!(block["tags"], "original");
        assert_eq!(cleaned["extractor"]["other"], 1);
    }

    #[test]
    fn oauth_argv_validates_target() {
        let argv = oauth_argv("gallery-dl", None, "reddit", "").expect("reddit oauth");
        assert!(argv.contains(&"oauth:reddit".to_owned()));
        assert!(argv.contains(&"extractor.input=true".to_owned()));
        assert!(oauth_argv("gallery-dl", None, "mastodon", "").is_err());
        assert!(oauth_argv("gallery-dl", None, "unknown-site", "").is_err());
    }

    #[test]
    fn studio_filter_starter_subset_and_search() {
        let specs = config_option_definitions("pixiv");
        assert!(!specs.is_empty());
        let starter = filter_studio_specs(&specs, "", false);
        assert!(starter.iter().any(|spec| spec.key == "base-directory"));
        assert!(starter.iter().all(|spec| {
            STARTER_SHARED_OPTIONS.contains(&spec.key.as_str())
                || STARTER_SITE_OPTIONS.contains(&spec.key.as_str())
        }));
        let all = filter_studio_specs(&specs, "", true);
        assert!(all.len() >= starter.len());
        let searched = filter_studio_specs(&specs, "ugoira", false);
        assert!(searched.iter().all(|spec| spec.key.contains("ugoira")));
        let catalog = vec!["instagram".to_owned(), "pixiv".to_owned()];
        assert_eq!(
            preferred_studio_site(&BTreeSet::new(), &catalog),
            "instagram"
        );
        let selected: BTreeSet<String> = ["pixiv".to_owned()].into_iter().collect();
        assert_eq!(preferred_studio_site(&selected, &catalog), "pixiv");
    }

    #[test]
    fn site_blocks_merge_presets_and_custom() {
        let mut vm = sample_vm();
        vm.selected_sites.insert("pixiv".to_owned());
        vm.custom_sites = "mysite".to_owned();
        let blocks = site_blocks(&vm.selected_sites, "mysite", &vm.state);
        assert!(blocks.get("pixiv").is_some(), "{blocks}");
        assert!(blocks.get("mysite").is_some(), "{blocks}");
        let proposed = proposed_config(&vm);
        assert!(proposed["extractor"]["pixiv"].is_object());
        assert!(proposed["extractor"]["mysite"].is_object());
    }

    #[test]
    fn directory_text_splitting_matches_python() {
        assert_eq!(
            split_directory_text("{category}; {subcategory}\nfoo"),
            ["{category}", "{subcategory}", "foo"]
        );
        assert!(split_directory_text(" ; \n").is_empty());
    }

    #[test]
    fn bundled_examples_have_titles_texts_and_parse() {
        assert!(!gdl_config::EXAMPLES.is_empty());
        for indonesian in [false, true] {
            let titles = example_titles(indonesian);
            assert_eq!(titles.len(), gdl_config::EXAMPLES.len());
            assert!(titles.iter().all(|title| !title.is_empty()));
            let (description, source) = example_texts(0, indonesian);
            assert!(!description.is_empty());
            assert!(!source.is_empty());
        }
        assert!(bundled_example(0).is_some_and(|value| value.is_object()));
        assert!(bundled_example(usize::MAX).is_none());
        let (description, source) = example_texts(usize::MAX, false);
        assert!(description.is_empty() && source.is_empty());
    }

    #[test]
    fn deep_merge_and_delete_path_edit_nested_objects() {
        let mut base = json!({"extractor": {"pixiv": {"filename": "a", "keep": 1}}});
        deep_merge(
            &mut base,
            &json!({"extractor": {"pixiv": {"filename": "b"}, "twitter": {"x": 2}}}),
        );
        assert_eq!(base["extractor"]["pixiv"]["filename"], json!("b"));
        assert_eq!(base["extractor"]["pixiv"]["keep"], json!(1));
        assert_eq!(base["extractor"]["twitter"]["x"], json!(2));
        deep_merge(&mut base, &json!({"extractor": "flat"}));
        assert_eq!(base["extractor"], json!("flat"));

        let mut doc = json!({"extractor": {"pixiv": {"postprocessors": [1]}}});
        delete_config_path(
            &mut doc,
            &[
                "extractor".to_owned(),
                "pixiv".to_owned(),
                "postprocessors".to_owned(),
            ],
        );
        assert!(doc["extractor"]["pixiv"].get("postprocessors").is_none());
        delete_config_path(&mut doc, &["missing".to_owned()]);
        delete_config_path(&mut doc, &[]);
    }

    #[test]
    fn proposed_config_applies_studio_draft_and_removals() {
        let mut vm = sample_vm();
        vm.existing = json!({
            "extractor": {"pixiv": {"postprocessors": [{"name": "zip"}], "filename": "old"}}
        });
        vm.studio_removals = vec![vec![
            "extractor".to_owned(),
            "pixiv".to_owned(),
            "postprocessors".to_owned(),
        ]];
        vm.studio_config = json!({
            "extractor": {"pixiv": {"filename": {"": "{id}.{extension}"}}}
        });
        let proposed = proposed_config(&vm);
        assert!(
            proposed["extractor"]["pixiv"]
                .get("postprocessors")
                .is_none(),
            "{proposed}"
        );
        assert_eq!(
            proposed["extractor"]["pixiv"]["filename"][""],
            json!("{id}.{extension}")
        );
    }

    #[test]
    fn stage_coverage_lists_every_python_entry_point() {
        let names: Vec<&str> = STAGE1_COVERAGE.iter().map(|(name, _)| *name).collect();
        for expected in [
            "ComposerFlowchart (download mode, 7 nodes)",
            "ComposerFlowchart (config mode, 4 nodes)",
            "open_config_builder",
        ] {
            assert!(names.contains(&expected), "missing {expected}");
        }
        assert!(
            STAGE1_COVERAGE
                .iter()
                .any(|(_, status)| status.contains("stage 2"))
        );
    }
}
