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
//! login-method panels, and a Site Config Studio listing driven by
//! `gdl_composer::config_option_definitions`.
//!
//! Stage 2 (W6-B2): the studio gained editor tabs hosting the four
//! structured editors (`ui/editor_*.slint` + `pages::editor_*.rs`):
//! After downloading (postprocessors), File Names & Folders (path
//! rules for `filename`/`directory`), File Types (content filter for
//! `file-filter`) and Structured Value (per-option JSON editor).
//! Committed edits land in the studio draft
//! (`App::composer_studio_config` + removals) and reach the saved
//! config through `proposed_config`.
//!
//! Stage 2 continued (W6-B3): generated per-option forms for every
//! catalog key (`config_option_definitions` + keys already in the
//! config) with goal filtering and pending edits, the full studio
//! reference tab (documented options resolved through
//! `gdl_config::resolve_config_path`), the per-site archive tab, the
//! typed advanced-option tab, the review/discard tab, the full
//! postprocessor catalog reached through the postprocessor editor's
//! "More options" button (the reference tab filtered to
//! `postprocessor.*` paths, like Python `open_postprocessor_catalog`),
//! the real OAuth process (start/stop/send through `gdl_logic`
//! `oauth_flow`, child output streamed and redacted off the GUI
//! thread, no shell), the guided Link Builder embedded in the job
//! card sharing `App::link_builder` with the standalone dialog, and
//! `copy_commands` through the OS clipboard (`arboard`).
//! `ensure_urls` deliberately keeps the local URL-shape validation:
//! the Rust crates have no gallery-dl extractor pattern catalog, so
//! full extractor matching remains a noted deviation (see
//! `STAGE1_COVERAGE`).

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value};

use gdl_composer::{
    ComposerState, ConfigOptionSpec, OAUTH_SITE_CHOICES, build_composer_argv_with_config,
    build_composer_config, composer_oauth_target, config_defaults, config_option_definitions,
    redact_auth_config,
};

use slint::ComponentHandle;

use crate::app::{
    App, AppWindow, ComposerProps, ComposerSitePair, ConfigValueProps, ContentFilterProps,
    PathRulesProps, PostprocessorProps, lock, refresh, spawn_and_post,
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

/// Map a download-layout tab constant to the visible tab strip. Config mode
/// prepends "Start here", so every logical tab is shifted by one.
fn logical_tab_index(config_only: bool, tab: i32) -> i32 {
    if config_only { tab + 1 } else { tab }
}

fn activate_logical_tab(props: &ComposerProps, tab: i32) {
    props.set_active_tab(logical_tab_index(props.get_config_only(), tab));
}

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
    /// Reference-tab path overrides (`apply_config_path_drafts`),
    /// applied after the studio overlay.
    pub path_overrides: Vec<(gdl_config::ConfigPath, Value)>,
    /// Reference-tab path removals, applied before the overrides.
    pub path_removals: Vec<gdl_config::ConfigPath>,
}

/// One unapplied generated-form edit (Python `site_options_pending`
/// entries: `(raw, parsed, acknowledged)`).
#[derive(Clone, Debug)]
pub struct GeneratedPending {
    pub kind: PendingKind,
    pub ack: bool,
}

/// Raw form contents awaiting the Apply parse step.
#[derive(Clone, Debug)]
pub enum PendingKind {
    /// Line-edit text, parsed with the spec type at apply time.
    Raw(String),
    /// Already-typed value (checkbox/combo/checklist control).
    Value(Value),
    /// Live structured-editor state, parsed at apply time.
    Structured(Box<crate::pages::editor_config_value::ConfigValueState>),
}

/// One unapplied reference-tab edit (Python `reference_pending`).
#[derive(Clone, Debug)]
pub struct RefPending {
    pub path: gdl_config::ConfigPath,
    pub document: String,
    pub site: String,
    pub subcategory: String,
    pub downloader: String,
    pub pp_index: usize,
    pub type_kind: String,
    pub raw: String,
    pub structured: Option<Box<crate::pages::editor_config_value::ConfigValueState>>,
    pub ack: bool,
}

/// Where the shared structured value editor currently commits: the
/// studio draft directly, the generated form's pending map, or the
/// reference tab's pending map.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ConfigValueMode {
    #[default]
    Draft,
    Generated,
    Reference,
}

/// Running OAuth helper process (Python `oauth_process`).  The
/// process handle is shared with the waiter thread polling for exit;
/// child output is streamed by reader threads that only post text to
/// the event loop.
#[derive(Clone, Debug)]
pub struct OAuthChild {
    pub process: Arc<Mutex<Child>>,
    pub stdin: Arc<Mutex<Option<ChildStdin>>>,
    pub site: String,
}

/// Stage-2 (W6-B3) composer state kept on `App` (one registration
/// field): generated/reference pendings, path-draft overrides, the
/// combo value tables the Slint models mirror, and the OAuth child.
#[derive(Clone, Debug, Default)]
pub struct Stage2State {
    pub generated_pending: BTreeMap<(String, String), GeneratedPending>,
    /// Detail choice-combo values parallel to the label model.
    pub generated_choices: Vec<Value>,
    /// Detail checklist values + checked flags (parallel models).
    pub checklist_values: Vec<String>,
    pub checklist_checked: Vec<bool>,
    pub reference_pending: BTreeMap<String, RefPending>,
    pub path_overrides: Vec<(gdl_config::ConfigPath, Value)>,
    pub path_removals: Vec<gdl_config::ConfigPath>,
    /// Raw documented paths parallel to the reference row model.
    pub ref_raw_paths: Vec<String>,
    /// Reference choice-combo values parallel to the label model.
    pub ref_choices: Vec<Value>,
    /// Reference site-combo values (index 0 = shared/all websites).
    pub ref_sites: Vec<String>,
    /// Reference page-type values (index 0 = whole website).
    pub ref_page_type_values: Vec<String>,
    /// Reference postprocessor-combo action indexes ("New" = len).
    pub ref_pp_values: Vec<usize>,
    /// Path currently loaded in the reference editor.
    pub ref_current_path: Option<gdl_config::ConfigPath>,
    /// Applied-status line of the loaded reference path (pending
    /// suffixes are appended to this, like Python `appliedStatus`).
    pub ref_status_base: String,
    pub config_value_mode: ConfigValueMode,
    pub oauth: Option<OAuthChild>,
    /// Account-managed OAuth must use the already-prepared private-cache
    /// argv instead of the normal active-config command.
    pub oauth_argv_override: Option<Vec<String>>,
    /// Site associated with the profile-specific OAuth argv.
    pub oauth_argv_override_site: Option<String>,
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
    // Reference-tab path drafts (Python `apply_config_path_drafts`):
    // removals first, then overrides, preserving peer keys.
    if (!vm.path_removals.is_empty() || !vm.path_overrides.is_empty())
        && let Some(root_map) = data.as_object().cloned()
    {
        let mut root = root_map;
        for path in &vm.path_removals {
            if let Ok(next) = gdl_config::edit_config_path(&root, path, None, true) {
                root = next;
            }
        }
        for (path, value) in &vm.path_overrides {
            if let Ok(next) = gdl_config::edit_config_path(&root, path, Some(value), false) {
                root = next;
            }
        }
        data = Value::Object(root);
    }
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
        // Remaining Python `_FRIENDLY_OPTION_NAMES` pairs (W6-B3).
        "include" => Some(("Include profile sections", "Sertakan bagian profil")),
        "original" => Some(("Use original files", "Gunakan file asli")),
        "quality" => Some(("Image quality", "Kualitas gambar")),
        "videos" => Some(("Video downloads", "Unduhan video")),
        "replies" => Some(("Include replies", "Sertakan balasan")),
        "comments" => Some(("Include comments", "Sertakan komentar")),
        "metadata" => Some(("Extra information", "Informasi tambahan")),
        "tags" => Some(("Tag language", "Bahasa tag")),
        "ugoira" => Some(("Animated artwork", "Karya animasi")),
        "pinned" => Some(("Include pinned posts", "Sertakan postingan tersemat")),
        "previews" => Some(("Use preview images", "Gunakan gambar pratinjau")),
        "embeds" => Some(("Include embedded media", "Sertakan media tersemat")),
        "max-posts" => Some(("Maximum posts", "Maksimum postingan")),
        "limit" => Some(("Results per request", "Hasil per permintaan")),
        "compression" => Some(("Archive compression", "Kompresi arsip")),
        "extension" => Some(("File extension", "Ekstensi file")),
        "files" => Some(("Files to include", "File yang disertakan")),
        "keep-files" => Some(("Keep original files", "Pertahankan file asli")),
        "mode" => Some(("Processing mode", "Cara pemrosesan")),
        "enabled" => Some(("Enable this feature", "Aktifkan fitur ini")),
        "depth" => Some((
            "How far to follow linked pages",
            "Seberapa jauh mengikuti halaman terkait",
        )),
        "filter" => Some(("Choose which files to download", "Pilih file yang diunduh")),
        "image-filter" => Some(("Filter images", "Saring gambar")),
        "filesize-min" => Some(("Minimum file size", "Ukuran file minimum")),
        "filesize-max" => Some(("Maximum file size", "Ukuran file maksimum")),
        "rate" => Some(("Download speed limit", "Batas kecepatan unduhan")),
        "chunk-size" => Some(("Size of each transfer block", "Ukuran setiap blok transfer")),
        "headers" => Some(("Request headers", "Header permintaan")),
        "progress" => Some(("Show download progress", "Tampilkan progres unduhan")),
        "log" => Some(("Log file", "File log")),
        "event" => Some(("When to run this action", "Kapan tindakan dijalankan")),
        "command" => Some(("Command to run", "Perintah yang dijalankan")),
        "commands" => Some(("Commands to run", "Perintah yang dijalankan")),
        "mtime" => Some((
            "Preserve file modification time",
            "Pertahankan waktu perubahan file",
        )),
        "part" => Some((
            "Use temporary files during downloads",
            "Gunakan file sementara saat mengunduh",
        )),
        "verify" => Some(("Verify server certificates", "Periksa sertifikat server")),
        "skip" => Some(("Handle existing files", "Penanganan file yang sudah ada")),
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

/// Starter help texts (Python `_STARTER_OPTION_HELP`).
pub fn starter_option_help(key: &str, indonesian: bool) -> Option<String> {
    let pair: Option<(&str, &str)> = match key {
        "base-directory" => Some((
            "Choose the main folder for this website's downloads.",
            "Pilih folder utama unduhan situs ini.",
        )),
        "filename" => Some((
            "Pattern for saved file names. Keep {extension} so files retain their type.",
            "Pola nama file tersimpan. Pertahankan {extension} agar jenis file tetap benar.",
        )),
        "archive" => Some((
            "Keeps a list of downloaded items so repeats can be skipped.",
            "Menyimpan daftar item terunduh agar unduhan berulang dapat dilewati.",
        )),
        "retries" => Some((
            "How many times to try again after a failed download.",
            "Berapa kali mencoba lagi setelah unduhan gagal.",
        )),
        "timeout" => Some((
            "How long to wait for a response before giving up.",
            "Lama menunggu respons sebelum berhenti.",
        )),
        "archive-pragma" => Some((
            "Advanced SQLite options. Leave the default unless needed. One command per row, e.g. journal_mode=WAL. This is a list, without names.",
            "Opsi lanjutan SQLite. Biarkan bawaan jika tidak diperlukan. Satu perintah per baris, mis. journal_mode=WAL. Ini daftar, tanpa kolom nama.",
        )),
        "archive-event" => Some((
            "Choose when to record a download: file = after saving a file; after = after finishing a post; skip = when a file is skipped. file is the usual choice.",
            "Pilih kapan riwayat dicatat: file = setelah file tersimpan; after = setelah satu postingan selesai; skip = saat file dilewati. Biasanya cukup file.",
        )),
        "extension-map" => Some((
            "Rename a file extension: left = original extension, right = replacement. Example: jpeg → jpg. This changes the name, not the file format.",
            "Ganti nama ekstensi: kiri = ekstensi asal, kanan = pengganti. Contoh: jpeg → jpg. Ini mengubah nama, bukan format isi file.",
        )),
        "previews" => Some((
            "Save preview images too. For Instagram: Enabled = all previews; Disabled = none; List = choose audio covers and/or video thumbnails.",
            "Simpan gambar pratinjau juga. Untuk Instagram: Aktif = semua pratinjau; Nonaktif = tidak ada; Daftar = pilih sampul audio dan/atau thumbnail video.",
        )),
        _ => None,
    };
    pair.map(|(en, id)| tr(indonesian, en, id))
}

/// Instagram `include` checklist labels (Python `_INSTAGRAM_INCLUDE_NAMES`).
pub fn instagram_include_name(choice: &str, indonesian: bool) -> Option<String> {
    let pair: Option<(&str, &str)> = match choice {
        "posts" => Some(("Posts (photos and videos)", "Posts (foto dan video)")),
        "reels" => Some(("Reels", "Reels")),
        "tagged" => Some(("Tagged posts", "Tagged (menandai akun)")),
        "stories" => Some(("Stories", "Stories (story)")),
        "highlights" => Some(("Story highlights", "Highlights (sorotan)")),
        "info" => Some(("Profile information", "Info (informasi profil)")),
        "avatar" => Some(("Profile picture", "Avatar (foto profil)")),
        _ => None,
    };
    pair.map(|(en, id)| tr(indonesian, en, id))
}

/// Studio form specs for one site (Python `site_form_specs`): the full
/// `config_option_definitions` catalog plus matching keys already
/// present in the site's config block, sorted by (group, key).
pub fn site_form_specs(
    category: &str,
    proposed: &Value,
    indonesian: bool,
) -> Vec<ConfigOptionSpec> {
    let mut specs = config_option_definitions(category);
    let known: BTreeSet<String> = specs.iter().map(|spec| spec.key.clone()).collect();
    let block = proposed
        .get("extractor")
        .and_then(|extractor| extractor.get(category))
        .and_then(Value::as_object);
    if let Some(block) = block {
        for (key, value) in block {
            if !known.contains(key) && valid_option_key(key) {
                specs.push(ConfigOptionSpec {
                    key: key.clone(),
                    value_type: gdl_composer::option_value_type(key, value).to_owned(),
                    default: Value::Null,
                    group: "From your config".to_owned(),
                    description: tr(
                        indonesian,
                        "Existing option from your config. Its value is preserved until you edit it.",
                        "Opsi lama dari config Anda. Nilainya dipertahankan sampai Anda mengeditnya.",
                    ),
                    choices: Vec::new(),
                    sensitive: gdl_core::is_sensitive_option_key(key),
                    scope: "site".to_owned(),
                    allowed_types: Vec::new(),
                    string_items: false,
                    example: String::new(),
                    choice_help: BTreeMap::new(),
                    suggestions: Vec::new(),
                });
            }
        }
    }
    specs.sort_by(|a, b| {
        (a.group.as_str(), a.key.as_str()).cmp(&(b.group.as_str(), b.key.as_str()))
    });
    specs
}

/// `[a-z][a-z0-9-]*` key shape (Python regexes for discovered options).
pub fn valid_option_key(key: &str) -> bool {
    let mut chars = key.chars();
    match chars.next() {
        Some(first) if first.is_ascii_lowercase() => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Where a spec's current value comes from (Python
/// `current_config_value` sources).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigValueSource {
    SiteOverride,
    InheritedGeneral,
    General,
    BuiltInDefault,
}

impl ConfigValueSource {
    pub fn label(self, indonesian: bool) -> String {
        match self {
            Self::SiteOverride => tr(indonesian, "Site override", "Override situs"),
            Self::InheritedGeneral => tr(indonesian, "Inherited General", "Warisan Umum"),
            Self::General => tr(indonesian, "General", "Umum"),
            Self::BuiltInDefault => tr(indonesian, "Built-in default", "Default bawaan"),
        }
        .to_owned()
    }

    /// Short form-state text (Python generated-form card labels).
    pub fn state_label(self, indonesian: bool) -> String {
        match self {
            Self::SiteOverride => tr(indonesian, "custom for this website", "khusus situs ini"),
            Self::InheritedGeneral => tr(
                indonesian,
                "from shared settings",
                "dari pengaturan bersama",
            ),
            _ => tr(indonesian, "default", "bawaan"),
        }
        .to_owned()
    }
}

/// Current effective value of one spec for `category` (Python
/// `current_config_value` against the proposed config).
pub fn current_config_value(
    category: &str,
    spec: &ConfigOptionSpec,
    proposed: &Value,
) -> (Value, ConfigValueSource, bool) {
    let empty = Map::new();
    let extractor = proposed
        .get("extractor")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    if !category.is_empty() {
        if let Some(block) = extractor.get(category).and_then(Value::as_object)
            && let Some(value) = block.get(&spec.key)
        {
            return (value.clone(), ConfigValueSource::SiteOverride, true);
        }
        if let Some(value) = extractor.get(&spec.key) {
            return (value.clone(), ConfigValueSource::InheritedGeneral, false);
        }
    } else if let Some(value) = extractor.get(&spec.key) {
        return (value.clone(), ConfigValueSource::General, true);
    }
    (
        spec.default.clone(),
        ConfigValueSource::BuiltInDefault,
        false,
    )
}

/// Goal combo codes (Python `site_options_goal` data order).
pub const STUDIO_GOALS: [&str; 6] = ["starter", "content", "paths", "history", "network", "after"];

/// Goal-filtered studio specs (Python `reload_site_options` matching).
/// Returns `(visible, hidden_count)` where hidden counts search
/// matches the beginner goal did not show.
pub fn goal_visible_specs(
    specs: &[ConfigOptionSpec],
    goal_index: i32,
    search: &str,
    show_all: bool,
    indonesian: bool,
) -> (Vec<ConfigOptionSpec>, usize) {
    let needle = search.trim().to_lowercase();
    let all_matches: Vec<ConfigOptionSpec> = specs
        .iter()
        .filter(|spec| {
            needle.is_empty()
                || format!(
                    "{} {} {} {}",
                    spec.key,
                    friendly_option_name(&spec.key, indonesian),
                    spec.group,
                    spec.description
                )
                .to_lowercase()
                .contains(&needle)
        })
        .cloned()
        .collect();
    let beginner_mode = needle.is_empty() && !show_all;
    let goal = STUDIO_GOALS[bounded_index(goal_index, STUDIO_GOALS.len())];
    let mut matching: Vec<ConfigOptionSpec> = if beginner_mode && goal == "paths" {
        let keys: [&str; 3] = ["base-directory", "directory", "filename"];
        all_matches
            .iter()
            .filter(|spec| keys.contains(&spec.key.as_str()))
            .cloned()
            .collect()
    } else if beginner_mode && goal == "history" {
        all_matches
            .iter()
            .filter(|spec| spec.key == "archive")
            .cloned()
            .collect()
    } else if beginner_mode && goal == "network" {
        let keys: [&str; 5] = ["retries", "timeout", "sleep", "sleep-request", "sleep-429"];
        all_matches
            .iter()
            .filter(|spec| keys.contains(&spec.key.as_str()))
            .cloned()
            .collect()
    } else if beginner_mode && goal == "content" {
        all_matches
            .iter()
            .filter(|spec| {
                spec.scope == "site" && STARTER_SITE_OPTIONS.contains(&spec.key.as_str())
            })
            .cloned()
            .collect()
    } else if beginner_mode {
        let mut specific: Vec<ConfigOptionSpec> = all_matches
            .iter()
            .filter(|spec| {
                spec.scope == "site"
                    && (STARTER_SITE_OPTIONS.contains(&spec.key.as_str())
                        || (spec.value_type == "boolean"
                            && (spec.group == "Content" || spec.group == "Metadata")))
            })
            .cloned()
            .collect();
        specific.sort_by_key(|spec| {
            STARTER_SITE_OPTIONS
                .iter()
                .position(|key| *key == spec.key)
                .unwrap_or(STARTER_SITE_OPTIONS.len())
        });
        if specific.is_empty() {
            specific = all_matches
                .iter()
                .filter(|spec| spec.scope == "site")
                .take(4)
                .cloned()
                .collect();
        }
        let mut picked: Vec<ConfigOptionSpec> = specific.into_iter().take(8).collect();
        picked.extend(
            all_matches
                .iter()
                .filter(|spec| {
                    spec.scope != "site" && STARTER_SHARED_OPTIONS.contains(&spec.key.as_str())
                })
                .cloned(),
        );
        picked
    } else {
        all_matches.clone()
    };
    // Beginner paths goal edits directory/filename through the guided
    // path-rules editor (File Names & Folders tab), not generated cards.
    if beginner_mode && goal == "paths" {
        matching.retain(|spec| spec.key != "directory" && spec.key != "filename");
    }
    let hidden = all_matches.len().saturating_sub(matching.len());
    (matching, hidden)
}

/// Editor control generated for one spec (Python card branches).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GeneratedControl {
    BoolCheck,
    ChoiceCombo,
    Checklist,
    Structured,
    Text,
}

pub fn generated_control_kind(spec: &ConfigOptionSpec, current: &Value) -> GeneratedControl {
    let all_string_choices =
        !spec.choices.is_empty() && spec.choices.iter().all(|choice| choice.is_string());
    if spec.value_type == "json"
        && all_string_choices
        && (spec.default.is_array() || spec.allowed_types.iter().any(|kind| kind == "list"))
    {
        return GeneratedControl::Checklist;
    }
    let boolean_choices = spec.choices.iter().all(|choice| choice.is_boolean());
    if spec.value_type == "boolean"
        && !spec.allowed_types.iter().any(|kind| kind == "list")
        && (spec.choices.is_empty() || (boolean_choices && spec.choices.len() <= 2))
    {
        return GeneratedControl::BoolCheck;
    }
    if !spec.choices.is_empty()
        && !spec.allowed_types.iter().any(|kind| kind == "list")
        && !spec.allowed_types.iter().any(|kind| kind == "object")
    {
        return GeneratedControl::ChoiceCombo;
    }
    if !spec.sensitive
        && (spec.value_type == "json"
            || spec.allowed_types.iter().any(|kind| kind == "list")
            || current.is_array()
            || current.is_object())
    {
        return GeneratedControl::Structured;
    }
    GeneratedControl::Text
}

fn pending_raw_empty(kind: &PendingKind) -> bool {
    match kind {
        PendingKind::Raw(text) => text.trim().is_empty(),
        PendingKind::Value(value) => value.is_null() || value.as_str().is_some_and(str::is_empty),
        PendingKind::Structured(_) => false,
    }
}

/// Parse every pending generated edit for `category` (Python
/// `apply_generated_site_options` validation, without the draft
/// merge).  Returns `(key, typed value)` pairs in key order.
pub fn parse_generated_pending(
    specs: &[ConfigOptionSpec],
    pending: &BTreeMap<(String, String), GeneratedPending>,
    category: &str,
    indonesian: bool,
) -> Result<Vec<(String, Value)>, String> {
    let mut parsed_pairs = Vec::new();
    for ((site, key), edit) in pending.iter() {
        if site != category {
            continue;
        }
        let Some(spec) = specs.iter().find(|spec| spec.key == *key) else {
            continue;
        };
        let friendly = friendly_option_name(key, indonesian);
        if spec.sensitive && (pending_raw_empty(&edit.kind) || !edit.ack) {
            return Err(tr(
                indonesian,
                &format!("Enter {friendly} and confirm plain-text storage."),
                &format!("Masukkan {friendly} dan konfirmasikan penyimpanan teks biasa."),
            ));
        }
        let value = match &edit.kind {
            PendingKind::Raw(text) => {
                gdl_composer::parse_typed_config_value(text, &spec.value_type)
                    .map_err(|error| format!("{friendly}: {error}"))?
            }
            PendingKind::Value(value) => value.clone(),
            PendingKind::Structured(state) => state
                .value()
                .map_err(|error| format!("{friendly}: {error}"))?,
        };
        if gdl_config::contains_config_secrets(&value) && !edit.ack {
            return Err(format!(
                "{friendly}: {}",
                tr(
                    indonesian,
                    "Confirm plain-text storage first.",
                    "Konfirmasikan penyimpanannya dalam teks biasa."
                )
            ));
        }
        parsed_pairs.push((key.clone(), value));
    }
    Ok(parsed_pairs)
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

/// Validate prepared links (Python `ensure_urls`). Extractor
/// recognition uses the local URL-shape check only: the Rust crates
/// have no gallery-dl extractor pattern catalog, so full extractor
/// matching stays a noted deviation (W6-B3 keeps shape validation).
/// The guided-builder merge lives in `collect_prepared_urls`.
pub fn ensure_urls(text: &str, indonesian: bool) -> Result<Vec<String>, String> {
    let validated = parse_url_lines(text, indonesian)?;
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
/// `requires_saved_config`, including studio/path draft overrides).
pub fn requires_saved_config(vm: &ComposerViewModel) -> bool {
    vm.state.apply_to_config
        || !vm.state.secret_value.is_empty()
        || !vm.state.extra_auth_value.is_empty()
        || !vm.studio_removals.is_empty()
        || !vm.path_overrides.is_empty()
        || !vm.path_removals.is_empty()
        || vm
            .studio_config
            .as_object()
            .is_some_and(|map| !map.is_empty())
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
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&backup_path, std::fs::Permissions::from_mode(0o600))
                .map_err(|error| gdl_core::redact_sensitive_text(&error.to_string()))?;
        }
        backup = Some(backup_path);
    }
    gdl_core::fsutil::atomic_write_text_with(
        target,
        text,
        gdl_core::fsutil::TextEncoding::Utf8,
        None,
        Some(0o600),
    )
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
// Reference tab / archive / advanced studio (Python studio tabs)
// ---------------------------------------------------------------------------

/// Reference group filter prefixes (Python `reference_group` order).
pub const REF_GROUP_PREFIXES: [&str; 7] = [
    "",
    "extractor.",
    "downloader.",
    "output.",
    "postprocessor.",
    "cache.",
    "jinja.",
];

/// Typed-value combo kinds (Python reference/advanced type combos).
pub const TYPED_KINDS: [&str; 6] = ["text", "boolean", "integer", "number", "json", "null"];

pub fn typed_kind(index: i32) -> &'static str {
    TYPED_KINDS[bounded_index(index, TYPED_KINDS.len())]
}

pub fn typed_kind_index(kind: &str) -> i32 {
    TYPED_KINDS
        .iter()
        .position(|candidate| *candidate == kind)
        .map_or(0, |index| index as i32)
}

/// Reference table rows `(raw path, label, section)` (Python
/// `reload_reference`): friendly label or capitalized last segment,
/// section = first two path segments.
pub fn filter_documented_options(
    options: &[Value],
    prefix: &str,
    needle: &str,
    indonesian: bool,
) -> Vec<(String, String, String)> {
    let needle = needle.trim().to_lowercase();
    options
        .iter()
        .filter_map(|entry| {
            let raw = entry.get("path").and_then(Value::as_str).unwrap_or("");
            if !raw.starts_with(prefix) {
                return None;
            }
            let parts: Vec<&str> = raw.split('.').collect();
            let last = parts.last().copied().unwrap_or(raw);
            let haystack = format!(
                "{raw} {} {}",
                entry
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
                friendly_option_name(last, indonesian)
            )
            .to_lowercase();
            if !needle.is_empty() && !haystack.contains(&needle) {
                return None;
            }
            let label = match last {
                "base-directory" | "filename" | "archive" | "retries" | "timeout" | "include"
                | "original" | "quality" | "videos" | "replies" | "comments" | "metadata"
                | "tags" | "ugoira" | "pinned" | "previews" | "embeds" | "max-posts" | "limit"
                | "compression" | "extension" | "files" | "keep-files" | "mode" | "enabled"
                | "depth" | "filter" | "image-filter" | "filesize-min" | "filesize-max"
                | "rate" | "proxy" | "chunk-size" | "postprocessors" | "headers" | "progress"
                | "log" | "directory" | "event" | "command" | "commands" | "mtime" | "part"
                | "verify" | "skip" | "cookies" | "cookies-update" | "username"
                | "archive-pragma" | "path-restrict" | "path-replace" | "path-strip"
                | "sleep-request" | "sleep-429" => friendly_option_name(last, indonesian),
                _ => {
                    let mut text = last.replace('-', " ");
                    if let Some(first) = text.get_mut(0..1) {
                        first.make_ascii_uppercase();
                    }
                    text
                }
            };
            let section = parts.iter().take(2).copied().collect::<Vec<_>>().join(".");
            Some((raw.to_owned(), label, section))
        })
        .collect()
}

/// Reference help text (Python `load_reference_editor`): description,
/// default, optional example and notes.
pub fn reference_help_text(entry: &Value, indonesian: bool) -> String {
    let description = entry
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("");
    let default_text = entry
        .get("default_text")
        .and_then(Value::as_str)
        .unwrap_or("");
    let default_rendered = if default_text.is_empty() {
        entry
            .get("default")
            .map(|value| value.to_string())
            .unwrap_or_else(|| "null".to_owned())
    } else {
        default_text.to_owned()
    };
    let mut text = format!(
        "{description}\n\n{}{default_rendered}",
        tr(indonesian, "Default: ", "Bawaan: ")
    );
    if let Some(example) = entry.get("example").and_then(Value::as_str)
        && !example.is_empty()
    {
        text.push_str(&format!(
            "\n\n{}{example}",
            tr(indonesian, "Example: ", "Contoh: ")
        ));
    }
    if let Some(notes) = entry.get("notes").and_then(Value::as_str)
        && !notes.is_empty()
    {
        text.push_str(&format!("\n\n{notes}"));
    }
    text
}

/// Stable map key for a config path (pending-draft keying).
pub fn path_key(path: &gdl_config::ConfigPath) -> String {
    path.iter()
        .map(|part| match part {
            gdl_config::ConfigPathPart::Key(key) => format!("k:{key}"),
            gdl_config::ConfigPathPart::Index(index) => format!("i:{index}"),
        })
        .collect::<Vec<_>>()
        .join("\u{1f}")
}

/// Insert or replace one path override (Python dict assignment).
pub fn upsert_path_override(
    overrides: &mut Vec<(gdl_config::ConfigPath, Value)>,
    path: gdl_config::ConfigPath,
    value: Value,
) {
    if let Some(existing) = overrides.iter_mut().find(|(p, _)| *p == path) {
        existing.1 = value;
    } else {
        overrides.push((path, value));
    }
}

/// Drop any override at `path`.
pub fn remove_path_override(
    overrides: &mut Vec<(gdl_config::ConfigPath, Value)>,
    path: &gdl_config::ConfigPath,
) {
    overrides.retain(|(p, _)| p != path);
}

/// Postprocessor catalog search text (Python
/// `open_postprocessor_catalog`).
pub fn postprocessor_catalog_search(name: &str) -> String {
    if name.is_empty() {
        "postprocessor.".to_owned()
    } else {
        format!("postprocessor.{name}.")
    }
}

/// Index of `wanted` in a combo value table, or 0 (Python
/// `findData` + `max(0, ...)` pattern).
pub fn find_value_index(values: &[usize], wanted: usize) -> i32 {
    values
        .iter()
        .position(|value| *value == wanted)
        .map_or(0, |index| index as i32)
}

/// `name` additions for a postprocessor reference edit (Python
/// `reference_action_name`): empty when the existing action already
/// resolves to `kind`, otherwise set the action's `name` field.
pub fn ref_action_name_additions(
    proposed: &Value,
    path: &gdl_config::ConfigPath,
    kind: &str,
) -> Vec<(gdl_config::ConfigPath, Value)> {
    if path.len() < 2 {
        return Vec::new();
    }
    let empty = Map::new();
    let root = proposed.as_object().unwrap_or(&empty);
    let action_path: gdl_config::ConfigPath = path[..path.len() - 1].to_vec();
    let (mut action, mut found) = gdl_config::config_path_value(root, &action_path, Value::Null);
    if !found && matches!(path[path.len() - 2], gdl_config::ConfigPathPart::Index(0)) {
        let items_path: gdl_config::ConfigPath = path[..path.len() - 2].to_vec();
        let (items, items_found) = gdl_config::config_path_value(root, &items_path, Value::Null);
        if items_found {
            action = items;
            found = true;
        }
    }
    if found
        && (action.is_object() || action.is_string())
        && gdl_config::resolved_postprocessor_action(root, &action, None)
            .get("name")
            .and_then(Value::as_str)
            == Some(kind)
    {
        return Vec::new();
    }
    let mut name_path = action_path;
    name_path.push(gdl_config::ConfigPathPart::Key("name".to_owned()));
    vec![(name_path, Value::String(kind.to_owned()))]
}

/// Advanced custom-option key shape
/// (`[A-Za-z][A-Za-z0-9_.-]*`, Python `apply_advanced`).
pub fn valid_advanced_key(key: &str) -> bool {
    let mut chars = key.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

/// Per-site archive draft pairs (Python `apply_archive` via
/// `site_archive_options`).
pub fn archive_draft_pairs(
    path: &str,
    duplicates: bool,
    format: &str,
) -> Result<Vec<(String, Value)>, String> {
    let block = gdl_composer::site_archive_options(path, duplicates, format)?;
    let mut pairs: Vec<(String, Value)> = block
        .as_object()
        .map(|map| map.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default();
    pairs.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(pairs)
}

// ---------------------------------------------------------------------------
// OAuth process helpers (Python `send_oauth_response` pure core)
// ---------------------------------------------------------------------------

/// What a Send-response click should do (Python branch on pixiv).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OAuthSend {
    /// Write the code plus newline to the child's stdin.
    PixivCode(String),
    /// GET this validated localhost callback URL on a worker thread.
    Callback(String),
}

/// Plan an OAuth Send (validation via `gdl_logic::oauth_flow`).
pub fn oauth_send_plan(site: &str, response: &str, indonesian: bool) -> Result<OAuthSend, String> {
    let value = response.trim();
    if value.is_empty() {
        return Err(tr(
            indonesian,
            "Enter the authorization response first.",
            "Masukkan respons otorisasi terlebih dahulu.",
        ));
    }
    if site.eq_ignore_ascii_case("pixiv") {
        return Ok(OAuthSend::PixivCode(value.to_owned()));
    }
    Ok(OAuthSend::Callback(gdl_logic::local_oauth_callback_url(
        site, value,
    )?))
}

/// HTTP request text for the validated localhost callback URL.
pub fn build_local_http_request(url: &str) -> Result<String, String> {
    let rest = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
    let target = match rest.find('/') {
        Some(index) => &rest[index..],
        None => "/",
    };
    if target.contains(['\r', '\n', ' ']) {
        return Err("Callback URL is invalid".to_owned());
    }
    Ok(format!(
        "GET {target} HTTP/1.1\r\nHost: localhost:6414\r\nConnection: close\r\nAccept: */*\r\n\r\n"
    ))
}

/// Classify an HTTP status line (200-299 delivered, else failed).
pub fn parse_http_status_line(line: &str) -> Result<(), String> {
    let code = line
        .split_whitespace()
        .nth(1)
        .and_then(|part| part.parse::<u16>().ok());
    match code {
        Some(code) if (200..300).contains(&code) => Ok(()),
        Some(code) => Err(format!("HTTP {code}")),
        None => Err("Invalid HTTP response".to_owned()),
    }
}

/// Blocking localhost GET (worker threads only; no proxy, like the
/// Python `QNetworkAccessManager` with `NoProxy`).
pub fn perform_local_callback_get(url: &str) -> Result<(), String> {
    use std::net::TcpStream;
    use std::time::Duration;
    let request = build_local_http_request(url)?;
    let mut stream = TcpStream::connect(("127.0.0.1", 6414u16))
        .map_err(|error| gdl_core::redact_sensitive_text(&error.to_string()))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    stream
        .write_all(request.as_bytes())
        .map_err(|error| gdl_core::redact_sensitive_text(&error.to_string()))?;
    let mut buffer = [0u8; 8192];
    let read = stream
        .read(&mut buffer)
        .map_err(|error| gdl_core::redact_sensitive_text(&error.to_string()))?;
    let text = String::from_utf8_lossy(&buffer[..read]);
    let first_line = text.lines().next().unwrap_or("");
    parse_http_status_line(first_line)
}

/// Read text from the OS clipboard (Python `paste_links`).
pub fn read_clipboard_text() -> Result<String, String> {
    let mut clipboard = arboard::Clipboard::new().map_err(|error| error.to_string())?;
    clipboard.get_text().map_err(|error| error.to_string())
}

/// Copy text to the OS clipboard (Python `QApplication.clipboard`).
pub fn copy_to_clipboard(text: &str) -> Result<(), String> {
    let mut clipboard = arboard::Clipboard::new().map_err(|error| error.to_string())?;
    clipboard
        .set_text(text.to_owned())
        .map_err(|error| error.to_string())
}

// ---------------------------------------------------------------------------
// Guided Link Builder collection (Python `ensure_urls` guided part)
// ---------------------------------------------------------------------------

fn parse_url_lines(text: &str, indonesian: bool) -> Result<Vec<String>, String> {
    let mut validated: Vec<String> = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let prefix = if indonesian { "Baris " } else { "Line " };
        let target = gdl_links::validate_url_shape(line)
            .map_err(|error| format!("{prefix}{}: {error}", index + 1))?;
        if !validated.contains(&target) {
            validated.push(target);
        }
    }
    Ok(validated)
}

/// Merge guided-builder links after the prepared links, de-duplicated
/// in encounter order (Python `append_built_links` semantics inside
/// `ensure_urls`).
pub fn merge_guided_links(validated: Vec<String>, guided: &[String]) -> Vec<String> {
    let mut merged = validated;
    for url in guided {
        if !url.trim().is_empty() && !merged.contains(url) {
            merged.push(url.clone());
        }
    }
    merged
}

/// Prepared links plus guided links (URL-shape validation only; full
/// extractor matching is unavailable in the Rust crates — noted
/// deviation, see the module header).
pub fn collect_prepared_urls(
    text: &str,
    guided: &[String],
    indonesian: bool,
) -> Result<Vec<String>, String> {
    let merged = merge_guided_links(parse_url_lines(text, indonesian)?, guided);
    if merged.is_empty() {
        return Err(tr(
            indonesian,
            "Add at least one URL.",
            "Tambahkan minimal satu URL.",
        ));
    }
    Ok(merged)
}

/// Whether the guided builder currently holds active input (Python
/// `ensure_urls` gate: batch text, or any visible field filled).
pub fn guided_links_active(state: &crate::pages::link_builder::LinkBuilderState) -> bool {
    if state.batch {
        return !state.batch_text.trim().is_empty();
    }
    let field_count =
        crate::pages::link_builder::field_specs(&state.site_key, &state.mode_key, false).len();
    state
        .fields
        .iter()
        .take(field_count.max(1))
        .any(|field| !field.trim().is_empty())
}

// ---------------------------------------------------------------------------
// Site Config Studio listing (stage 1: read-only rows)
// ---------------------------------------------------------------------------

/// Starter subset (stage-1 behaviour): shared starters plus site
/// starters.  Kept for the structured-value tab's key list; the
/// generated form itself uses [`goal_visible_specs`].
#[allow(dead_code)]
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
    app.composer_stage2.config_value_mode = ConfigValueMode::Draft;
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

// ---------------------------------------------------------------------------
// Generated per-option form (Python `reload_site_options` cards)
// ---------------------------------------------------------------------------

fn value_truthy(value: &Value) -> bool {
    match value {
        Value::Bool(flag) => *flag,
        Value::String(text) => gdl_core::safe_bool(Some(text), false),
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0),
        _ => false,
    }
}

/// Choice-combo label for one typed choice value.
fn choice_label(value: &Value, beginner: bool, indonesian: bool) -> String {
    match value {
        Value::Bool(flag) if beginner => tr(
            indonesian,
            if *flag { "Enabled" } else { "Disabled" },
            if *flag { "Aktif" } else { "Nonaktif" },
        )
        .to_owned(),
        Value::String(text) if beginner => {
            let mut label = text.replace('-', " ");
            if let Some(first) = label.get_mut(0..1) {
                first.make_ascii_uppercase();
            }
            label
        }
        Value::Null => "null".to_owned(),
        Value::Bool(flag) => flag.to_string(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// Proposed config as a map (editor input documents).
fn proposed_map(window: &AppWindow, app: &App) -> Map<String, Value> {
    let vm = view_model_from_window(window, app);
    proposed_config(&vm)
        .as_object()
        .cloned()
        .unwrap_or_default()
}

/// Studio rows + status + Apply-button state (Python
/// `update_site_options_status`).
fn sync_generated_status(window: &AppWindow, app: &App) {
    let props = global(window);
    let category = studio_site(window);
    if category.is_empty() {
        return;
    }
    let indonesian = window.get_indonesian();
    let vm = view_model_from_window(window, app);
    let proposed = proposed_config(&vm);
    let specs = site_form_specs(&category, &proposed, indonesian);
    let (visible, hidden) = goal_visible_specs(
        &specs,
        props.get_studio_goal_index(),
        &props.get_studio_search_text(),
        props.get_studio_show_all(),
        indonesian,
    );
    let pending_count = app
        .composer_stage2
        .generated_pending
        .keys()
        .filter(|(site, _)| site == &category)
        .count();
    let rows: Vec<crate::app::ComposerStudioRow> = visible
        .iter()
        .map(|spec| {
            let (current, source, _explicit) = current_config_value(&category, spec, &proposed);
            let current_text = if spec.sensitive && source != ConfigValueSource::BuiltInDefault {
                "<hidden>".to_owned()
            } else {
                value_to_string(&current)
            };
            crate::app::ComposerStudioRow {
                key: spec.key.clone().into(),
                group: spec.group.clone().into(),
                value_type: spec.value_type.clone().into(),
                default_text: value_to_string(&spec.default).into(),
                description: spec.description.clone().into(),
                sensitive: spec.sensitive,
                scope: spec.scope.clone().into(),
                current_text: current_text.into(),
                source_text: source.label(indonesian).into(),
                pending: app
                    .composer_stage2
                    .generated_pending
                    .contains_key(&(category.clone(), spec.key.clone())),
            }
        })
        .collect();
    let shown = rows.len();
    props.set_studio_model(slint::ModelRc::new(slint::VecModel::from(rows)));
    let hidden_part = if hidden > 0 {
        tr(
            indonesian,
            &format!(" · {hidden} more under Show all settings"),
            &format!(" · {hidden} lainnya di Tampilkan semua pengaturan"),
        )
    } else {
        String::new()
    };
    props.set_studio_status_text(
        format!(
            "{category}: {}{hidden_part} · {}",
            tr(
                indonesian,
                &format!("{shown} settings shown"),
                &format!("{shown} pengaturan tampil")
            ),
            tr(
                indonesian,
                &format!("{pending_count} change(s) ready to apply."),
                &format!("{pending_count} perubahan siap diterapkan.")
            )
        )
        .into(),
    );
    props.set_studio_apply_enabled(pending_count > 0);
    props.set_studio_apply_text(
        tr(
            indonesian,
            &format!("Apply changes for {category} ({pending_count})"),
            &format!("Terapkan perubahan untuk {category} ({pending_count})"),
        )
        .into(),
    );
}

/// First visible generated-form key for the current studio site.
fn first_visible_generated_key(window: &AppWindow, app: &App) -> String {
    let props = global(window);
    let category = studio_site(window);
    let indonesian = window.get_indonesian();
    let vm = view_model_from_window(window, app);
    let proposed = proposed_config(&vm);
    let specs = site_form_specs(&category, &proposed, indonesian);
    let (visible, _) = goal_visible_specs(
        &specs,
        props.get_studio_goal_index(),
        &props.get_studio_search_text(),
        props.get_studio_show_all(),
        indonesian,
    );
    visible
        .first()
        .map_or_else(String::new, |spec| spec.key.clone())
}

/// Reselect the detail option: keep the current key when still
/// visible under the goal/search filter, else the first visible key.
fn reselect_generated_visible(window: &AppWindow, app: &mut App) {
    let props = global(window);
    let selected = props.get_studio_selected_key().to_string();
    let indonesian = window.get_indonesian();
    let site = studio_site(window);
    let specs = site_form_specs(&site, &Value::Object(proposed_map(window, app)), indonesian);
    let (visible, _) = goal_visible_specs(
        &specs,
        props.get_studio_goal_index(),
        &props.get_studio_search_text(),
        props.get_studio_show_all(),
        indonesian,
    );
    let target = if visible.iter().any(|spec| spec.key == selected) {
        selected
    } else {
        visible
            .first()
            .map_or_else(String::new, |spec| spec.key.clone())
    };
    if !target.is_empty() {
        select_generated_option(window, app, &target);
    }
}

/// Host the structured editor for one generated spec with the given
/// starting value (Python card `StructuredConfigEditor` setup).
fn init_generated_structured(
    window: &AppWindow,
    app: &mut App,
    site: &str,
    spec: &ConfigOptionSpec,
    pending_state: Option<crate::pages::editor_config_value::ConfigValueState>,
    current: &Value,
) {
    use crate::pages::editor_config_value::{
        ConfigValueConfigure, open_config_value_editor, sync_config_value,
    };
    if let Some(state) = pending_state {
        sync_config_value(window, &state);
        app.composer_stage2.config_value_mode = ConfigValueMode::Generated;
        app.editor_config_value = Some(state);
        app.editor_config_value_target = Some((site.to_owned(), spec.key.clone()));
        return;
    }
    let indonesian = window.get_indonesian();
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
        if spec.key == "extension-map" {
            Some(serde_json::json!({"jpeg": "jpg"}))
        } else {
            None
        }
    });
    let hint_owned;
    let hint: &str = if spec.key == "previews" && site != "instagram" {
        &spec.description
    } else if let Some(help) = starter_option_help(&spec.key, indonesian) {
        hint_owned = help;
        &hint_owned
    } else {
        &spec.description
    };
    let mut state = open_config_value_editor(window, indonesian);
    state.configure(ConfigValueConfigure {
        allowed_types: types.clone(),
        string_items: spec.string_items
            || spec.key == "archive-pragma"
            || spec.key == "extension-map",
        item_choices: if spec.choices.is_empty() {
            spec.suggestions.clone()
        } else {
            spec.choices.clone()
        },
        hint,
        example,
        name_hint: if spec.key == "extension-map" {
            "jpeg"
        } else {
            ""
        },
        value_hint: if spec.key == "extension-map" {
            "jpg"
        } else if spec.key == "archive-pragma" {
            "journal_mode=WAL"
        } else {
            ""
        },
        allow_default_key: spec.key == "directory" || spec.key == "filename",
    });
    let base = if current.is_null() {
        if types == ["object"] {
            serde_json::json!({})
        } else {
            serde_json::json!([])
        }
    } else {
        current.clone()
    };
    state.set_value(&base);
    sync_config_value(window, &state);
    app.composer_stage2.config_value_mode = ConfigValueMode::Generated;
    app.editor_config_value = Some(state);
    app.editor_config_value_target = Some((site.to_owned(), spec.key.clone()));
}

/// Load one generated-form option into the detail editor (Python card
/// control construction for the selected spec).
pub fn select_generated_option(window: &AppWindow, app: &mut App, key: &str) {
    let props = global(window);
    let category = studio_site(window);
    let indonesian = window.get_indonesian();
    let vm = view_model_from_window(window, app);
    let proposed = proposed_config(&vm);
    let specs = site_form_specs(&category, &proposed, indonesian);
    let Some(spec) = specs.into_iter().find(|spec| spec.key == key) else {
        props.set_studio_selected_key(String::new().into());
        props.set_studio_detail_control(4);
        props.set_studio_detail_text(String::new().into());
        props.set_studio_detail_remove_enabled(false);
        return;
    };
    let (current, source, explicit) = current_config_value(&category, &spec, &proposed);
    let pending = app
        .composer_stage2
        .generated_pending
        .get(&(category.clone(), spec.key.clone()))
        .cloned();
    props.set_studio_selected_key(spec.key.clone().into());
    props.set_studio_detail_title(
        format!(
            "{}  ·  {}",
            friendly_option_name(&spec.key, indonesian),
            source.state_label(indonesian)
        )
        .into(),
    );
    let beginner = props.get_studio_search_text().trim().is_empty() && !props.get_studio_show_all();
    let help = if spec.key == "previews" && category != "instagram" {
        spec.description.clone()
    } else {
        starter_option_help(&spec.key, indonesian).unwrap_or_else(|| spec.description.clone())
    };
    props.set_studio_detail_help(help.into());
    let control = generated_control_kind(&spec, &current);
    props.set_studio_detail_control(match control {
        GeneratedControl::BoolCheck => 0,
        GeneratedControl::ChoiceCombo => 1,
        GeneratedControl::Checklist => 2,
        GeneratedControl::Structured => 3,
        GeneratedControl::Text => 4,
    });
    props.set_studio_detail_sensitive(spec.sensitive);
    let mut ack_visible = spec.sensitive;
    match control {
        GeneratedControl::BoolCheck => {
            let flag = match &pending {
                Some(GeneratedPending {
                    kind: PendingKind::Value(value),
                    ..
                }) => value_truthy(value),
                _ => value_truthy(&current),
            };
            props.set_studio_detail_bool(flag);
        }
        GeneratedControl::ChoiceCombo => {
            let effective = match &pending {
                Some(GeneratedPending {
                    kind: PendingKind::Value(value),
                    ..
                }) => value.clone(),
                _ => current.clone(),
            };
            let mut values = spec.choices.clone();
            if !values.contains(&effective) {
                values.insert(0, effective.clone());
            }
            let labels: Vec<slint::SharedString> = values
                .iter()
                .map(|value| choice_label(value, beginner, indonesian).into())
                .collect();
            let index = values
                .iter()
                .position(|value| *value == effective)
                .unwrap_or(0);
            app.composer_stage2.generated_choices = values;
            props
                .set_studio_detail_choice_model(slint::ModelRc::new(slint::VecModel::from(labels)));
            props.set_studio_detail_choice_index(index as i32);
            let effective_text = match &effective {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            props.set_studio_detail_choice_text(effective_text.into());
        }
        GeneratedControl::Checklist => {
            let choice_strings: Vec<String> = spec
                .choices
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            let selected: Vec<String> = match &pending {
                Some(GeneratedPending {
                    kind: PendingKind::Value(Value::Array(items)),
                    ..
                }) => items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect(),
                _ => match &current {
                    Value::String(text) if text == "all" => choice_strings.clone(),
                    Value::String(text) => text
                        .split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect(),
                    Value::Array(items) => items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect(),
                    _ => Vec::new(),
                },
            };
            let mut values = choice_strings.clone();
            for value in &selected {
                if !values.contains(value) {
                    values.push(value.clone());
                }
            }
            let labels: Vec<slint::SharedString> = values
                .iter()
                .map(|value| {
                    let label = if category == "instagram" && spec.key == "include" {
                        instagram_include_name(value, indonesian)
                    } else {
                        None
                    }
                    .unwrap_or_else(|| {
                        let mut text = value.replace('-', " ");
                        if let Some(first) = text.get_mut(0..1) {
                            first.make_ascii_uppercase();
                        }
                        text
                    });
                    label.into()
                })
                .collect();
            let checked: Vec<bool> = values
                .iter()
                .map(|value| selected.contains(value))
                .collect();
            app.composer_stage2.checklist_values = values;
            app.composer_stage2.checklist_checked = checked.clone();
            props.set_studio_detail_checklist_model(slint::ModelRc::new(slint::VecModel::from(
                labels,
            )));
            props.set_studio_detail_checklist_checked(slint::ModelRc::new(slint::VecModel::from(
                checked,
            )));
        }
        GeneratedControl::Structured => {
            let pending_state = match &pending {
                Some(GeneratedPending {
                    kind: PendingKind::Structured(state),
                    ..
                }) => Some((**state).clone()),
                _ => None,
            };
            if pending_state.is_none() && gdl_config::contains_config_secrets(&current) {
                ack_visible = true;
            }
            init_generated_structured(window, app, &category, &spec, pending_state, &current);
        }
        GeneratedControl::Text => {
            let text = match &pending {
                Some(GeneratedPending {
                    kind: PendingKind::Raw(raw),
                    ..
                }) => raw.clone(),
                Some(GeneratedPending {
                    kind: PendingKind::Value(value),
                    ..
                }) => value_to_string(value),
                _ => {
                    if spec.sensitive {
                        String::new()
                    } else {
                        value_to_string(&current)
                    }
                }
            };
            props.set_studio_detail_text(text.into());
            props.set_studio_detail_placeholder(
                if spec.sensitive {
                    tr(
                        indonesian,
                        "Enter replacement (stored value hidden)",
                        "Masukkan pengganti (nilai lama tersembunyi)",
                    )
                } else {
                    tr(indonesian, "Enter a value", "Masukkan nilai")
                }
                .into(),
            );
            props.set_studio_detail_browse_visible(
                spec.key == "base-directory" || spec.key == "archive",
            );
        }
    }
    props.set_studio_detail_ack_visible(ack_visible);
    props.set_studio_detail_ack(pending.as_ref().is_some_and(|edit| edit.ack));
    props.set_studio_detail_remove_enabled(explicit || pending.is_some());
}

/// Record one detail-control edit as pending (Python `mark_change`).
fn store_generated_pending(window: &AppWindow, app: &mut App, kind: PendingKind) {
    let props = global(window);
    let key = props.get_studio_selected_key().to_string();
    if key.is_empty() {
        return;
    }
    let site = studio_site(window);
    let ack = props.get_studio_detail_ack();
    app.composer_stage2
        .generated_pending
        .insert((site, key), GeneratedPending { kind, ack });
    sync_generated_status(window, app);
}

/// Apply pending generated edits for one site into the studio draft
/// (Python `apply_generated_site_options` success path).
pub fn apply_generated_for_site(
    window: &AppWindow,
    app: &mut App,
    category: &str,
) -> Result<(), String> {
    let indonesian = window.get_indonesian();
    if app
        .composer_stage2
        .generated_pending
        .keys()
        .all(|(site, _)| site != category)
    {
        return Ok(());
    }
    let proposed = Value::Object(proposed_map(window, app));
    let specs = site_form_specs(category, &proposed, indonesian);
    let pairs = parse_generated_pending(
        &specs,
        &app.composer_stage2.generated_pending,
        category,
        indonesian,
    )?;
    for (key, value) in pairs {
        set_draft_value(app, category, &key, Some(value));
    }
    app.composer_stage2
        .generated_pending
        .retain(|(site, _), _| site != category);
    sync_generated_status(window, app);
    let selected = global(window).get_studio_selected_key().to_string();
    if !selected.is_empty() {
        select_generated_option(window, app, &selected);
    }
    refresh_preview(window, app);
    Ok(())
}

/// Remove/use-default for the selected generated option.
fn remove_generated_option(window: &AppWindow, app: &mut App) {
    let props = global(window);
    let key = props.get_studio_selected_key().to_string();
    if key.is_empty() {
        return;
    }
    let site = studio_site(window);
    app.composer_stage2
        .generated_pending
        .remove(&(site.clone(), key.clone()));
    set_draft_value(app, &site, &key, None);
    sync_generated_status(window, app);
    select_generated_option(window, app, &key);
    refresh_preview(window, app);
}

// ---------------------------------------------------------------------------
// Reference tab (Python reference page + pending drafts)
// ---------------------------------------------------------------------------

fn ref_site_name(window: &AppWindow, app: &App) -> String {
    let index = bounded_index(
        global(window).get_ref_site_index(),
        app.composer_stage2.ref_sites.len(),
    );
    app.composer_stage2
        .ref_sites
        .get(index)
        .cloned()
        .unwrap_or_default()
}

fn ref_selected_raw(window: &AppWindow, app: &App) -> String {
    let index = bounded_index(
        global(window).get_ref_selected_index(),
        app.composer_stage2.ref_raw_paths.len(),
    );
    app.composer_stage2
        .ref_raw_paths
        .get(index)
        .cloned()
        .unwrap_or_default()
}

fn valid_page_type_key(key: &str) -> bool {
    let mut chars = key.chars();
    match chars.next() {
        Some(first) if first.is_ascii_lowercase() => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_'))
}

/// Rebuild the page-type combo (Python `refresh_page_types`).
fn rebuild_ref_page_types(window: &AppWindow, app: &mut App, site: &str) {
    let indonesian = window.get_indonesian();
    let mut choices: BTreeSet<String> =
        gdl_config::installed_page_types(site).into_iter().collect();
    if !site.is_empty() {
        let option_keys: BTreeSet<String> = config_option_definitions(site)
            .into_iter()
            .map(|spec| spec.key)
            .collect();
        let proposed = proposed_map(window, app);
        if let Some(block) = proposed
            .get("extractor")
            .and_then(|extractor| extractor.get(site))
            .and_then(Value::as_object)
        {
            for (key, value) in block {
                if value.is_object() && !option_keys.contains(key) && valid_page_type_key(key) {
                    choices.insert(key.clone());
                }
            }
        }
    }
    let mut values = vec![String::new()];
    let mut labels: Vec<slint::SharedString> =
        vec![tr(indonesian, "Whole website", "Seluruh situs").into()];
    for key in choices {
        let mut label = key.replace('-', " ");
        if let Some(first) = label.get_mut(0..1) {
            first.make_ascii_uppercase();
        }
        labels.push(label.into());
        values.push(key);
    }
    app.composer_stage2.ref_page_type_values = values;
    let props = global(window);
    props.set_ref_page_type_model(slint::ModelRc::new(slint::VecModel::from(labels)));
    props.set_ref_page_type_index(0);
}

/// Reload reference rows + editor (Python `reload_reference`).
pub fn reload_reference(window: &AppWindow, app: &mut App, reset_selection: bool) {
    let props = global(window);
    let prefix =
        REF_GROUP_PREFIXES[bounded_index(props.get_ref_group_index(), REF_GROUP_PREFIXES.len())];
    let options = gdl_composer::documented_config_options();
    let rows = filter_documented_options(
        &options,
        prefix,
        &props.get_ref_search_text(),
        window.get_indonesian(),
    );
    let labels: Vec<slint::SharedString> = rows
        .iter()
        .map(|(_, label, section)| format!("{label} · {section}").into())
        .collect();
    app.composer_stage2.ref_raw_paths = rows.iter().map(|(raw, _, _)| raw.clone()).collect();
    let index = if reset_selection {
        0
    } else {
        bounded_index(props.get_ref_selected_index(), rows.len())
    };
    props.set_ref_model(slint::ModelRc::new(slint::VecModel::from(labels)));
    props.set_ref_selected_index(index as i32);
    load_reference_editor(window, app);
}

/// Open the full postprocessor catalog at one action (Python
/// `open_postprocessor_catalog`): reference tab filtered to
/// `postprocessor.<name>.` for the site and action index.
pub fn open_postprocessor_catalog(
    window: &AppWindow,
    app: &mut App,
    site: &str,
    name: &str,
    row: i32,
) {
    let props = global(window);
    let group = REF_GROUP_PREFIXES
        .iter()
        .position(|prefix| *prefix == "postprocessor.")
        .unwrap_or(0);
    props.set_ref_group_index(group as i32);
    props.set_ref_search_text(postprocessor_catalog_search(name).into());
    let site_index = app
        .composer_stage2
        .ref_sites
        .iter()
        .position(|candidate| candidate == site)
        .unwrap_or(0);
    props.set_ref_site_index(site_index as i32);
    reload_reference(window, app, true);
    let pp = find_value_index(&app.composer_stage2.ref_pp_values, row.max(0) as usize);
    props.set_ref_pp_index(pp);
    load_reference_editor(window, app);
    // Per-event action summary for this target (Python studio status).
    {
        let proposed = proposed_map(window, app);
        if let Ok((actions, _)) =
            crate::pages::editor_postprocessor::postprocessor_actions(&proposed, site)
            && !actions.is_empty()
        {
            let grouped = crate::pages::editor_postprocessor::actions_by_event(&actions, &proposed);
            if !grouped.is_empty() {
                let line = grouped
                    .iter()
                    .map(|(event, titles)| format!("{event}: {}", titles.join(", ")))
                    .collect::<Vec<_>>()
                    .join("; ");
                let current = props.get_ref_status_text().to_string();
                props.set_ref_status_text(format!("{current} · {line}").into());
            }
        }
    }
    props.set_studio_tab_index(5);
}

fn ref_path_dotted(path: &gdl_config::ConfigPath) -> String {
    path.iter()
        .map(path_part_text)
        .collect::<Vec<_>>()
        .join(".")
}

/// Load the selected documented option into the reference editor
/// (Python `load_reference_editor`).
pub fn load_reference_editor(window: &AppWindow, app: &mut App) {
    let props = global(window);
    let indonesian = window.get_indonesian();
    let raw = ref_selected_raw(window, app);
    let options = gdl_composer::documented_config_options();
    let entry = options
        .iter()
        .find(|item| item.get("path").and_then(Value::as_str) == Some(raw.as_str()))
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));
    let proposed = proposed_map(window, app);
    let site_name = ref_site_name(window, app);
    let is_postprocessor = raw.starts_with("postprocessor.");
    let choose_site =
        is_postprocessor || raw.starts_with("extractor.*.") || raw.starts_with("extractor.[");
    props.set_ref_site_visible(choose_site);
    let page_controls = raw.starts_with("extractor.*.") && !site_name.is_empty();
    props.set_ref_subcategory_visible(page_controls);
    props.set_ref_page_visible(page_controls);
    props.set_ref_downloader_visible(raw.starts_with("downloader.*."));
    props.set_ref_pp_visible(is_postprocessor);
    if is_postprocessor {
        rebuild_ref_postprocessors(window, app, &proposed, &site_name, &raw);
    }
    props.set_ref_help_text(reference_help_text(&entry, indonesian).into());

    let pp_index = app
        .composer_stage2
        .ref_pp_values
        .get(bounded_index(
            props.get_ref_pp_index(),
            app.composer_stage2.ref_pp_values.len(),
        ))
        .copied()
        .unwrap_or(0);
    let downloader = ["", "http", "ytdl"][bounded_index(props.get_ref_downloader_index(), 3)];
    let subcategory = props.get_ref_subcategory_text().to_string();
    let resolved =
        gdl_config::resolve_config_path(&raw, &site_name, &subcategory, downloader, pp_index);
    let Ok(path) = resolved else {
        app.composer_stage2.ref_current_path = None;
        app.composer_stage2.ref_status_base = tr(
            indonesian,
            "Choose a compatible website above for a setting shared by a family of websites.",
            "Pilih situs yang sesuai di atas untuk pengaturan keluarga situs.",
        );
        props.set_ref_status_text(app.composer_stage2.ref_status_base.clone().into());
        props.set_ref_can_edit(false);
        props.set_ref_value_text(String::new().into());
        props.set_ref_ack_visible(false);
        props.set_ref_choice_visible(false);
        props.set_ref_remove_enabled(false);
        return;
    };
    props.set_ref_can_edit(true);
    let default_value = entry.get("default").cloned().unwrap_or(Value::Null);
    let (mut node, mut explicit) = gdl_config::config_path_value(&proposed, &path, default_value);
    if is_postprocessor && !explicit {
        let parent: gdl_config::ConfigPath = path[..path.len() - 1].to_vec();
        let (mut action, mut found) =
            gdl_config::config_path_value(&proposed, &parent, Value::Null);
        if !found && matches!(path[path.len() - 2], gdl_config::ConfigPathPart::Index(0)) {
            let items_path: gdl_config::ConfigPath = path[..path.len() - 2].to_vec();
            let (items, items_found) =
                gdl_config::config_path_value(&proposed, &items_path, Value::Null);
            if items_found {
                action = items;
                found = true;
            }
        }
        if found && (action.is_object() || action.is_string()) {
            let last = path_part_text(path.last().expect("path has a last part"));
            if let Some(value) =
                gdl_config::resolved_postprocessor_action(&proposed, &action, None).get(&last)
            {
                node = value.clone();
            }
        }
        explicit = false;
    }
    let entry_type = entry
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("text")
        .to_owned();
    let mut type_index = typed_kind_index(&entry_type);
    let actual_type = match &node {
        Value::Bool(_) => Some("boolean"),
        Value::Number(number) if number.is_i64() || number.is_u64() => Some("integer"),
        Value::Number(_) => Some("number"),
        Value::Array(_) | Value::Object(_) => Some("json"),
        Value::String(_) => Some("text"),
        Value::Null => None,
    };
    if let Some(kind) = actual_type {
        type_index = typed_kind_index(kind);
    }
    let last_name = path.last().map(path_part_text).unwrap_or_default();
    let pending = app
        .composer_stage2
        .reference_pending
        .get(&path_key(&path))
        .cloned();

    // Structured editor configuration (Python `reference_structured.configure`).
    {
        use crate::pages::editor_config_value::{
            ConfigValueConfigure, open_config_value_editor, sync_config_value,
        };
        let mut allowed: Vec<String> = entry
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
        if allowed.is_empty() {
            allowed = vec!["list".to_owned(), "object".to_owned()];
        }
        let string_items = entry
            .get("string_items")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            || last_name == "extension-map";
        let mut item_choices: Vec<Value> = entry
            .get("choices")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if item_choices.is_empty() {
            item_choices = entry
                .get("suggestions")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
        }
        let example_text = entry.get("example").and_then(Value::as_str).unwrap_or("");
        let example = gdl_composer::config_example_value(example_text).or_else(|| {
            if last_name == "extension-map" {
                Some(serde_json::json!({"jpeg": "jpg"}))
            } else {
                None
            }
        });
        let hint = if last_name == "previews" {
            entry
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned()
        } else {
            starter_option_help(&last_name, indonesian).unwrap_or_else(|| {
                entry
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned()
            })
        };
        let pending_state: Option<crate::pages::editor_config_value::ConfigValueState> = pending
            .as_ref()
            .and_then(|pending| pending.structured.clone())
            .map(|state| *state);
        let mut state = match pending_state {
            Some(state) => state,
            None => {
                let mut fresh = open_config_value_editor(window, indonesian);
                fresh.configure(ConfigValueConfigure {
                    allowed_types: allowed.clone(),
                    string_items,
                    item_choices,
                    hint: &hint,
                    example,
                    name_hint: if last_name == "extension-map" {
                        "jpeg"
                    } else {
                        ""
                    },
                    value_hint: if last_name == "extension-map" {
                        "jpg"
                    } else if last_name == "archive-pragma" {
                        "journal_mode=WAL"
                    } else {
                        ""
                    },
                    allow_default_key: last_name == "directory" || last_name == "filename",
                });
                let declared = entry
                    .get("declared_type")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let structured_value = if node.is_null() {
                    if declared.contains("object") {
                        serde_json::json!({})
                    } else {
                        serde_json::json!([])
                    }
                } else {
                    node.clone()
                };
                fresh.set_value(&structured_value);
                fresh
            }
        };
        state.indonesian = indonesian;
        sync_config_value(window, &state);
        app.composer_stage2.config_value_mode = ConfigValueMode::Reference;
        app.editor_config_value = Some(state);
        app.editor_config_value_target = Some((site_name.clone(), last_name.clone()));
    }

    let sensitive = gdl_core::is_sensitive_option_key(&last_name);
    let mut ack_visible = sensitive || typed_kind(type_index) == "json";
    if let Some(pending) = &pending {
        type_index = typed_kind_index(&pending.type_kind);
        if sensitive || pending.type_kind == "json" {
            ack_visible = true;
        }
    }
    props.set_ref_type_index(type_index);
    props.set_ref_value_password(sensitive);
    props.set_ref_ack_visible(ack_visible);
    props.set_ref_ack(pending.as_ref().is_some_and(|pending| pending.ack));
    props.set_ref_value_placeholder(
        if sensitive {
            tr(
                indonesian,
                "Existing secret hidden; enter a replacement",
                "Rahasia lama tersembunyi; masukkan pengganti",
            )
        } else {
            tr(
                indonesian,
                "Typed value for selected path",
                "Nilai sesuai tipe untuk path terpilih",
            )
        }
        .into(),
    );
    let value_text = match &pending {
        Some(pending) => pending.raw.clone(),
        None if sensitive => String::new(),
        None => match &node {
            Value::Null => String::new(),
            Value::Bool(flag) => flag.to_string(),
            Value::Array(_) | Value::Object(_) => node.to_string(),
            other => value_to_string(other),
        },
    };
    props.set_ref_value_text(value_text.into());

    let mut choices: Vec<Value> = entry
        .get("choices")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if entry_type == "boolean" && choices.is_empty() {
        choices = vec![Value::Bool(true), Value::Bool(false)];
    }
    let mut labels: Vec<slint::SharedString> = vec![
        tr(
            indonesian,
            "Enter a custom value below",
            "Masukkan nilai khusus di bawah",
        )
        .into(),
    ];
    for choice in &choices {
        labels.push(choice_label(choice, false, indonesian).into());
    }
    let matching = if pending.is_some() {
        0
    } else {
        choices
            .iter()
            .position(|choice| *choice == node)
            .map_or(0, |index| index + 1)
    };
    app.composer_stage2.ref_choices = choices.clone();
    props.set_ref_choice_model(slint::ModelRc::new(slint::VecModel::from(labels)));
    props.set_ref_choice_index(matching as i32);
    props.set_ref_choice_visible(!choices.is_empty() && !sensitive);

    let status_base = format!(
        "{} · {}",
        ref_path_dotted(&path),
        tr(
            indonesian,
            if explicit {
                "Set in config"
            } else {
                "Manual default"
            },
            if explicit {
                "Diatur dalam config"
            } else {
                "Default manual"
            }
        )
    );
    app.composer_stage2.ref_status_base = status_base.clone();
    let status = if pending.is_some() {
        format!(
            "{status_base} · {}",
            tr(indonesian, "Unsaved draft", "Draft belum disimpan")
        )
    } else {
        status_base
    };
    props.set_ref_status_text(status.into());
    props.set_ref_remove_enabled(explicit || pending.is_some());
    app.composer_stage2.ref_current_path = Some(path);
}

/// Rebuild the postprocessor action combo (Python
/// `load_reference_editor` postprocessor branch).
fn rebuild_ref_postprocessors(
    window: &AppWindow,
    app: &mut App,
    proposed: &Map<String, Value>,
    site_name: &str,
    raw: &str,
) {
    let indonesian = window.get_indonesian();
    let mut base: gdl_config::ConfigPath =
        vec![gdl_config::ConfigPathPart::Key("extractor".to_owned())];
    if !site_name.is_empty() {
        base.push(gdl_config::ConfigPathPart::Key(site_name.to_owned()));
    }
    base.push(gdl_config::ConfigPathPart::Key("postprocessors".to_owned()));
    let (items_value, _) = gdl_config::config_path_value(proposed, &base, Value::Null);
    let items: Vec<Value> = match &items_value {
        Value::Array(items) => items.clone(),
        Value::Object(_) | Value::String(_) => vec![items_value.clone()],
        _ => Vec::new(),
    };
    let kind = raw.split('.').nth(1).unwrap_or("");
    let previous = app
        .composer_stage2
        .ref_pp_values
        .get(bounded_index(
            global(window).get_ref_pp_index(),
            app.composer_stage2.ref_pp_values.len(),
        ))
        .copied();
    let mut values: Vec<usize> = Vec::new();
    let mut labels: Vec<slint::SharedString> = Vec::new();
    for (index, item) in items.iter().enumerate() {
        if (item.is_object() || item.is_string())
            && gdl_config::resolved_postprocessor_action(proposed, item, None)
                .get("name")
                .and_then(Value::as_str)
                == Some(kind)
        {
            labels.push(format!("{kind} #{}", index + 1).into());
            values.push(index);
        }
    }
    labels.push(
        tr(
            indonesian,
            &format!("New {kind} action"),
            &format!("Tindakan {kind} baru"),
        )
        .into(),
    );
    values.push(items.len());
    let selected = previous.map_or(0, |wanted| find_value_index(&values, wanted));
    app.composer_stage2.ref_pp_values = values;
    let props = global(window);
    props.set_ref_pp_model(slint::ModelRc::new(slint::VecModel::from(labels)));
    props.set_ref_pp_index(selected);
}

fn ref_pending_suffix(window: &AppWindow, app: &App) -> String {
    let indonesian = window.get_indonesian();
    let count = app.composer_stage2.reference_pending.len();
    format!(
        " · {}",
        tr(
            indonesian,
            &format!("{count} unsaved edit(s); Save config saves all"),
            &format!("{count} edit belum disimpan; Simpan config menyimpan semua")
        )
    )
}

/// Snapshot current reference-editor contents into pending drafts
/// (Python `mark_reference_dirty`).
pub fn mark_reference_dirty(window: &AppWindow, app: &mut App) {
    let props = global(window);
    let Some(path) = app.composer_stage2.ref_current_path.clone() else {
        return;
    };
    let type_kind = typed_kind(props.get_ref_type_index()).to_owned();
    let structured = (type_kind == "json")
        .then(|| app.editor_config_value.clone())
        .flatten()
        .map(Box::new);
    let pending = RefPending {
        path: path.clone(),
        document: ref_selected_raw(window, app),
        site: ref_site_name(window, app),
        subcategory: props.get_ref_subcategory_text().to_string(),
        downloader: ["", "http", "ytdl"][bounded_index(props.get_ref_downloader_index(), 3)]
            .to_owned(),
        pp_index: app
            .composer_stage2
            .ref_pp_values
            .get(bounded_index(
                props.get_ref_pp_index(),
                app.composer_stage2.ref_pp_values.len(),
            ))
            .copied()
            .unwrap_or(0),
        type_kind,
        raw: props.get_ref_value_text().to_string(),
        structured,
        ack: props.get_ref_ack(),
    };
    reserve_ref_postprocessor_name(window, app, &pending);
    let key = path_key(&path);
    app.composer_stage2.reference_pending.insert(key, pending);
    let suffix = ref_pending_suffix(window, app);
    props.set_ref_remove_enabled(true);
    props.set_ref_status_text(format!("{}{suffix}", app.composer_stage2.ref_status_base).into());
}

/// Structured-editor variant of `mark_reference_dirty`.
fn mark_reference_dirty_structured(
    window: &AppWindow,
    app: &mut App,
    state: &crate::pages::editor_config_value::ConfigValueState,
) {
    let props = global(window);
    let Some(path) = app.composer_stage2.ref_current_path.clone() else {
        return;
    };
    let pending = RefPending {
        path: path.clone(),
        document: ref_selected_raw(window, app),
        site: ref_site_name(window, app),
        subcategory: props.get_ref_subcategory_text().to_string(),
        downloader: ["", "http", "ytdl"][bounded_index(props.get_ref_downloader_index(), 3)]
            .to_owned(),
        pp_index: app
            .composer_stage2
            .ref_pp_values
            .get(bounded_index(
                props.get_ref_pp_index(),
                app.composer_stage2.ref_pp_values.len(),
            ))
            .copied()
            .unwrap_or(0),
        type_kind: typed_kind(props.get_ref_type_index()).to_owned(),
        raw: state.snapshot().raw,
        structured: Some(Box::new(state.clone())),
        ack: props.get_ref_ack(),
    };
    reserve_ref_postprocessor_name(window, app, &pending);
    let last = path.last().map(path_part_text).unwrap_or_default();
    let secret = gdl_core::is_sensitive_option_key(&last)
        || state
            .value()
            .is_ok_and(|value| gdl_config::contains_config_secrets(&value));
    if secret {
        props.set_ref_ack_visible(true);
    }
    let key = path_key(&path);
    app.composer_stage2.reference_pending.insert(key, pending);
    let suffix = ref_pending_suffix(window, app);
    props.set_ref_remove_enabled(true);
    props.set_ref_status_text(format!("{}{suffix}", app.composer_stage2.ref_status_base).into());
}

/// Reserve a postprocessor action `name` immediately (Python dirty
/// marking reserves the new action's name).
fn reserve_ref_postprocessor_name(window: &AppWindow, app: &mut App, pending: &RefPending) {
    if !pending.document.starts_with("postprocessor.") {
        return;
    }
    let kind = pending.document.split('.').nth(1).unwrap_or("");
    let proposed = Value::Object(proposed_map(window, app));
    for (path, value) in ref_action_name_additions(&proposed, &pending.path, kind) {
        upsert_path_override(&mut app.composer_stage2.path_overrides, path, value);
    }
}

fn parse_ref_pending_value(pending: &RefPending) -> Result<Value, String> {
    if pending.type_kind == "json" {
        match &pending.structured {
            Some(state) => state.value(),
            None => gdl_composer::parse_typed_config_value(&pending.raw, "json"),
        }
    } else {
        gdl_composer::parse_typed_config_value(&pending.raw, &pending.type_kind)
    }
}

/// Apply all pending reference edits (Python
/// `apply_pending_reference_options`).
pub fn apply_pending_reference(window: &AppWindow, app: &mut App) -> Result<(), String> {
    if app.composer_stage2.reference_pending.is_empty() {
        return Ok(());
    }
    let indonesian = window.get_indonesian();
    let pendings: Vec<RefPending> = app
        .composer_stage2
        .reference_pending
        .values()
        .cloned()
        .collect();
    let mut root = proposed_map(window, app);
    let mut additions: Vec<(gdl_config::ConfigPath, Value)> = Vec::new();
    for pending in &pendings {
        let dotted = ref_path_dotted(&pending.path);
        let fail = |app: &mut App, error: String| -> String {
            // Reposition the editor on the failing draft (Python).
            global(window).set_ref_group_index(0);
            global(window).set_ref_search_text(pending.document.clone().into());
            if let Some(index) = app
                .composer_stage2
                .ref_sites
                .iter()
                .position(|site| site == &pending.site)
            {
                global(window).set_ref_site_index(index as i32);
            }
            global(window).set_ref_subcategory_text(pending.subcategory.clone().into());
            global(window).set_ref_downloader_index(match pending.downloader.as_str() {
                "http" => 1,
                "ytdl" => 2,
                _ => 0,
            });
            let pp = find_value_index(&app.composer_stage2.ref_pp_values, pending.pp_index);
            global(window).set_ref_pp_index(pp);
            global(window).set_studio_tab_index(5);
            reload_reference(window, app, true);
            format!("{dotted}: {error}")
        };
        let value = match parse_ref_pending_value(pending) {
            Ok(value) => value,
            Err(error) => return Err(fail(app, error)),
        };
        let last = pending.path.last().map(path_part_text).unwrap_or_default();
        if (gdl_core::is_sensitive_option_key(&last) || gdl_config::contains_config_secrets(&value))
            && !pending.ack
        {
            let error = tr(
                indonesian,
                "Confirm plain-text storage first.",
                "Konfirmasikan penyimpanan teks biasa.",
            );
            return Err(fail(app, error));
        }
        let mut pending_additions = vec![(pending.path.clone(), value)];
        if pending.document.starts_with("postprocessor.") {
            let kind = pending.document.split('.').nth(1).unwrap_or("");
            pending_additions.extend(ref_action_name_additions(
                &Value::Object(root.clone()),
                &pending.path,
                kind,
            ));
        }
        for (path, add_value) in &pending_additions {
            match gdl_config::edit_config_path(&root, path, Some(add_value), false) {
                Ok(next) => root = next,
                Err(error) => return Err(fail(app, error)),
            }
            additions.push((path.clone(), add_value.clone()));
        }
    }
    for (path, value) in additions {
        upsert_path_override(&mut app.composer_stage2.path_overrides, path.clone(), value);
        app.composer_stage2
            .path_removals
            .retain(|existing| existing != &path);
    }
    app.composer_stage2.reference_pending.clear();
    load_reference_editor(window, app);
    refresh_preview(window, app);
    Ok(())
}

/// Apply the currently loaded reference value (Python
/// `set_reference_option`).
pub fn apply_reference_option(window: &AppWindow, app: &mut App) -> bool {
    let props = global(window);
    let indonesian = window.get_indonesian();
    let Some(path) = app.composer_stage2.ref_current_path.clone() else {
        return false;
    };
    let type_kind = typed_kind(props.get_ref_type_index());
    let value = if type_kind == "json" {
        match app.editor_config_value.clone() {
            Some(state) => state.value(),
            None => gdl_composer::parse_typed_config_value(&props.get_ref_value_text(), "json"),
        }
    } else {
        gdl_composer::parse_typed_config_value(&props.get_ref_value_text(), type_kind)
    };
    let value = match value {
        Ok(value) => value,
        Err(error) => {
            show_message_at(
                window,
                app,
                &tr(indonesian, "Config path", "Path config"),
                &error,
            );
            return false;
        }
    };
    let last = path.last().map(path_part_text).unwrap_or_default();
    if (gdl_core::is_sensitive_option_key(&last) || gdl_config::contains_config_secrets(&value))
        && !props.get_ref_ack()
    {
        show_message_at(
            window,
            app,
            &tr(indonesian, "Config path", "Path config"),
            &tr(
                indonesian,
                "Confirm plain-text storage first.",
                "Konfirmasikan penyimpanan teks biasa.",
            ),
        );
        return false;
    }
    let mut additions = vec![(path.clone(), value)];
    let raw = ref_selected_raw(window, app);
    if raw.starts_with("postprocessor.") {
        let kind = raw.split('.').nth(1).unwrap_or("");
        let proposed = Value::Object(proposed_map(window, app));
        additions.extend(ref_action_name_additions(&proposed, &path, kind));
    }
    // Validate against the proposed config first (Python discards the
    // trial application but surfaces path errors).
    let root = proposed_map(window, app);
    let mut trial = root;
    for (add_path, add_value) in &additions {
        match gdl_config::edit_config_path(&trial, add_path, Some(add_value), false) {
            Ok(next) => trial = next,
            Err(error) => {
                show_message_at(
                    window,
                    app,
                    &tr(indonesian, "Config path", "Path config"),
                    &error,
                );
                return false;
            }
        }
    }
    for (add_path, add_value) in additions {
        upsert_path_override(
            &mut app.composer_stage2.path_overrides,
            add_path.clone(),
            add_value,
        );
        app.composer_stage2
            .path_removals
            .retain(|existing| existing != &add_path);
    }
    app.composer_stage2
        .reference_pending
        .remove(&path_key(&path));
    refresh_preview(window, app);
    load_reference_editor(window, app);
    true
}

/// Remove/use-default the loaded reference option.
pub fn remove_reference_option(window: &AppWindow, app: &mut App) {
    let Some(path) = app.composer_stage2.ref_current_path.clone() else {
        return;
    };
    remove_path_override(&mut app.composer_stage2.path_overrides, &path);
    app.composer_stage2
        .reference_pending
        .remove(&path_key(&path));
    if !app.composer_stage2.path_removals.contains(&path) {
        app.composer_stage2.path_removals.push(path);
    }
    refresh_preview(window, app);
    load_reference_editor(window, app);
}

/// Apply generated + reference pendings (Python
/// `apply_pending_site_options`).
pub fn apply_all_pending(window: &AppWindow, app: &mut App) -> Result<(), String> {
    apply_pending_reference(window, app)?;
    let categories: Vec<String> = app
        .composer_stage2
        .generated_pending
        .keys()
        .map(|(site, _)| site.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    for category in categories {
        apply_generated_for_site(window, app, &category)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Archive / advanced / review studio tabs
// ---------------------------------------------------------------------------

/// Load per-site archive fields (Python `load_archive`).
pub fn sync_archive_fields(window: &AppWindow, app: &App) {
    let props = global(window);
    let site = props.get_arch_site_value().to_string();
    let proposed = proposed_map(window, app);
    let block = proposed
        .get("extractor")
        .and_then(|extractor| extractor.get(&site))
        .and_then(Value::as_object);
    let path_text = block
        .and_then(|block| block.get("archive"))
        .map(value_to_string)
        .unwrap_or_default();
    let format_text = block
        .and_then(|block| block.get("archive-format"))
        .map(value_to_string)
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "{service}{user}{id}_{num}".to_owned());
    let duplicates = block
        .and_then(|block| block.get("duplicates"))
        .is_some_and(value_truthy);
    props.set_arch_path_text(path_text.into());
    props.set_arch_format_text(format_text.into());
    props.set_arch_duplicates(duplicates);
}

/// Apply per-site archive settings into the draft (Python
/// `apply_archive`).
pub fn apply_archive_settings(window: &AppWindow, app: &mut App) {
    let props = global(window);
    let indonesian = window.get_indonesian();
    let site = props.get_arch_site_value().to_string();
    if site.is_empty() || !site_catalog().contains(&site) {
        show_message_at(
            window,
            app,
            &tr(indonesian, "Archive settings", "Pengaturan archive"),
            &tr(
                indonesian,
                "Choose an installed gallery-dl extractor from the list.",
                "Pilih extractor gallery-dl terpasang dari daftar.",
            ),
        );
        return;
    }
    match archive_draft_pairs(
        &props.get_arch_path_text(),
        props.get_arch_duplicates(),
        &props.get_arch_format_text(),
    ) {
        Ok(pairs) => {
            for (key, value) in pairs {
                set_draft_value(app, &site, &key, Some(value));
            }
            refresh_preview(window, app);
        }
        Err(error) => show_message_at(
            window,
            app,
            &tr(indonesian, "Archive settings", "Pengaturan archive"),
            &error,
        ),
    }
}

/// Advanced-tab sensitive visibility (Python
/// `update_advanced_visibility`).
pub fn sync_advanced_visibility(window: &AppWindow) {
    let props = global(window);
    let key = props.get_adv_key_text().to_string();
    props.set_adv_sensitive_visible(gdl_core::is_sensitive_option_key(&key));
}

/// Apply one typed advanced option (Python `apply_advanced`).
pub fn apply_advanced_option(window: &AppWindow, app: &mut App) {
    let props = global(window);
    let indonesian = window.get_indonesian();
    let title = tr(indonesian, "Advanced option", "Opsi lanjutan");
    let site = props.get_adv_site_value().to_string().trim().to_lowercase();
    if site.is_empty() || !site_catalog().contains(&site) {
        show_message_at(
            window,
            app,
            &title,
            &tr(
                indonesian,
                "Choose an installed gallery-dl extractor from the list.",
                "Pilih extractor gallery-dl terpasang dari daftar.",
            ),
        );
        return;
    }
    let key = props.get_adv_key_text().to_string();
    let key = key.trim();
    if !valid_advanced_key(key) {
        show_message_at(
            window,
            app,
            &title,
            &tr(
                indonesian,
                "Enter a valid option key.",
                "Masukkan nama opsi yang valid.",
            ),
        );
        return;
    }
    if gdl_core::is_sensitive_option_key(key) && !props.get_adv_ack() {
        show_message_at(
            window,
            app,
            &title,
            &tr(
                indonesian,
                "Confirm plain-text storage for this sensitive option.",
                "Konfirmasikan penyimpanan teks biasa untuk opsi sensitif ini.",
            ),
        );
        return;
    }
    match gdl_composer::parse_typed_config_value(
        &props.get_adv_value_text(),
        typed_kind(props.get_adv_type_index()),
    ) {
        Ok(value) => {
            set_draft_value(app, &site, key, Some(value));
            props.set_adv_value_text(String::new().into());
            refresh_preview(window, app);
        }
        Err(error) => show_message_at(window, app, &title, &error),
    }
}

/// Review tab texts (Python `update_studio_preview`).
pub fn sync_studio_review(window: &AppWindow, app: &App) {
    let props = global(window);
    let indonesian = window.get_indonesian();
    let vm = view_model_from_window(window, app);
    let proposed = proposed_config(&vm);
    let safe = redact_auth_config(&proposed, &[]);
    props.set_studio_review_text(
        serde_json::to_string_pretty(&safe)
            .unwrap_or_else(|_| "{}".to_owned())
            .into(),
    );
    props.set_studio_summary_text(describe_changes(&vm.existing, &proposed, indonesian).into());
}

/// Clear every staged studio/path draft and editor snapshot so a newly
/// loaded config starts from a clean draft (`composer-import-config` /
/// `composer-use-example`).  Without this, edits staged against the old
/// config leak into the imported one when it is saved or applied.
fn reset_composer_drafts(app: &mut App) {
    app.composer_studio_config = serde_json::json!({});
    app.composer_studio_removals = Vec::new();
    app.composer_studio_site = String::new();
    app.editor_config_value = None;
    app.editor_config_value_target = None;
    app.editor_content_filter = None;
    app.editor_path_rules = None;
    app.editor_path_snapshots = std::collections::BTreeMap::new();
    app.editor_postprocessor = None;
    stop_oauth_process(app);
    app.composer_stage2 = Stage2State::default();
}

/// Discard every studio draft change (Python `discard_draft`).
pub fn discard_studio_draft(window: &AppWindow, app: &mut App) {
    app.composer_studio_config = serde_json::json!({});
    app.composer_studio_removals = Vec::new();
    app.composer_stage2.generated_pending.clear();
    app.composer_stage2.reference_pending.clear();
    app.composer_stage2.path_overrides = Vec::new();
    app.composer_stage2.path_removals = Vec::new();
    init_all_studio_editors(window, app);
    sync_generated_status(window, app);
    let first = first_visible_generated_key(window, app);
    if !first.is_empty() {
        select_generated_option(window, app, &first);
    }
    reload_reference(window, app, false);
    sync_archive_fields(window, app);
    sync_studio_review(window, app);
    refresh_preview(window, app);
}

// ---------------------------------------------------------------------------
// OAuth process (Python `oauth_process`): start/stop/send on a real
// child process; output readers and the exit waiter run on worker
// threads and only post text to the event loop.  No shell is used:
// the argv built by `oauth_argv` runs via `Command::new(..).args(..)`.
// ---------------------------------------------------------------------------

fn oauth_selected_site(window: &AppWindow) -> &'static str {
    OAUTH_SITE_CHOICES[bounded_index(
        global(window).get_oauth_site_index(),
        OAUTH_SITE_CHOICES.len(),
    )]
}

/// Guidance/placeholder/send-button sync (Python
/// `sync_auth_site_from_oauth`).
fn sync_oauth_props(window: &AppWindow, app: &App) {
    let props = global(window);
    let indonesian = window.get_indonesian();
    let site = app
        .composer_stage2
        .oauth_argv_override_site
        .clone()
        .unwrap_or_else(|| oauth_selected_site(window).to_owned());
    props.set_oauth_running(app.composer_stage2.oauth.is_some());
    if let Ok(guidance) = gdl_logic::oauth_flow_guidance(&site) {
        props.set_oauth_guidance_text(guidance.into());
    }
    let pixiv = site == "pixiv";
    props.set_oauth_send_text(
        tr(
            indonesian,
            if pixiv {
                "Send Pixiv code"
            } else {
                "Send callback URL"
            },
            if pixiv {
                "Kirim code Pixiv"
            } else {
                "Kirim URL callback"
            },
        )
        .into(),
    );
    props.set_oauth_response_placeholder(
        tr(
            indonesian,
            if pixiv {
                "Pixiv code or callback URL"
            } else {
                "Full HTTPS redirect or localhost:6414 URL"
            },
            if pixiv {
                "Code Pixiv atau URL callback"
            } else {
                "URL redirect HTTPS atau localhost:6414 lengkap"
            },
        )
        .into(),
    );
}

fn append_oauth_status(window: &AppWindow, text: &str) {
    if text.is_empty() {
        return;
    }
    let props = global(window);
    let current = props.get_oauth_status_text().to_string();
    props.set_oauth_status_text(format!("{current}{text}").into());
}

/// Stop the OAuth child if running (Python `stop_oauth`/`cleanup_oauth`;
/// std `Child::kill` replaces terminate-then-kill).
pub(crate) fn stop_oauth_process(app: &mut App) {
    if let Some(oauth) = app.composer_stage2.oauth.take()
        && let Ok(mut child) = oauth.process.lock()
    {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Spawn one output-reader thread posting redacted chunks to the UI.
fn spawn_oauth_reader<R>(mut reader: R, weak: slint::Weak<AppWindow>)
where
    R: Read + Send + 'static,
{
    std::thread::spawn(move || {
        let mut redactor = gdl_core::OAuthOutputRedactor::new();
        let mut buffer = [0u8; 4096];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    let text = String::from_utf8_lossy(&buffer[..read]).into_owned();
                    let shown = redactor.feed(&text);
                    if !shown.is_empty() {
                        let weak = weak.clone();
                        let shown = shown.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(window) = weak.upgrade() {
                                append_oauth_status(&window, &shown);
                            }
                        });
                    }
                }
            }
        }
        let tail = redactor.finish();
        if !tail.is_empty() {
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(window) = weak.upgrade() {
                    append_oauth_status(&window, &tail);
                }
            });
        }
    });
}

/// Start the OAuth helper (Python `start_oauth`).
pub fn start_oauth(window: &AppWindow, app_arc: &Arc<Mutex<App>>) {
    let Ok(mut app) = app_arc.lock() else {
        return;
    };
    if app.composer_stage2.oauth.is_some() {
        return;
    }
    let indonesian = window.get_indonesian();
    let props = global(window);
    let site = app
        .composer_stage2
        .oauth_argv_override_site
        .clone()
        .unwrap_or_else(|| oauth_selected_site(window).to_owned());
    let instance = props.get_oauth_instance_text().to_string();
    let override_argv = app.composer_stage2.oauth_argv_override.clone();
    let argv = if let Some(argv) = override_argv {
        argv
    } else {
        match oauth_argv(
            &app.controller.gdl_cmd,
            app.controller.config_path.as_deref(),
            &site,
            &instance,
        ) {
            Ok(argv) => argv,
            Err(error) => {
                app.controller.append_log(&format!("[OAuth] {error}"));
                show_message_at(window, &mut app, "OAuth", &error);
                return;
            }
        }
    };
    let guidance = match gdl_logic::oauth_flow_guidance(&site) {
        Ok(guidance) => guidance,
        Err(error) => {
            show_message_at(window, &mut app, "OAuth", &error);
            return;
        }
    };
    let Some((program, args)) = argv.split_first() else {
        show_message_at(window, &mut app, "OAuth", "Empty OAuth command.");
        return;
    };
    let spawned = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(error) => {
            let message = gdl_core::redact_sensitive_text(&error.to_string());
            props.set_oauth_status_text(
                format!(
                    "{}{message}",
                    tr(
                        indonesian,
                        "Could not start OAuth: ",
                        "Tidak dapat memulai OAuth: "
                    )
                )
                .into(),
            );
            return;
        }
    };
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let process = Arc::new(Mutex::new(child));
    app.composer_stage2.oauth = Some(OAuthChild {
        process: Arc::clone(&process),
        stdin: Arc::new(Mutex::new(stdin)),
        site: site.to_owned(),
    });
    props.set_oauth_status_text(
        format!(
            "{}{guidance}\n",
            tr(
                indonesian,
                "Starting official gallery-dl OAuth flow...\nYour browser should open. Complete authorization there and return here.\n\n",
                "Memulai alur OAuth resmi gallery-dl...\nBrowser akan terbuka. Selesaikan otorisasi di sana lalu kembali ke sini.\n\n"
            )
        )
        .into(),
    );
    sync_oauth_props(window, &app);
    let weak = window.as_weak();
    if let Some(reader) = stdout {
        spawn_oauth_reader(reader, weak.clone());
    }
    if let Some(reader) = stderr {
        spawn_oauth_reader(reader, weak.clone());
    }
    // Exit waiter: polls `try_wait` off the GUI thread, then posts the
    // finished line and re-enables the controls (Python
    // `oauth_finished`).
    let waited = Arc::clone(&process);
    let done_app = Arc::clone(app_arc);
    std::thread::spawn(move || {
        let code = loop {
            let status = {
                let Ok(mut child) = waited.lock() else {
                    break -1;
                };
                child.try_wait()
            };
            match status {
                Ok(Some(status)) => break status.code().unwrap_or(-1),
                Ok(None) => std::thread::sleep(std::time::Duration::from_millis(120)),
                Err(_) => break -1,
            }
        };
        let _post = slint::invoke_from_event_loop(move || {
            if let Some(window) = weak.upgrade() {
                let indonesian = window.get_indonesian();
                append_oauth_status(
                    &window,
                    &format!(
                        "\n{}",
                        tr(
                            indonesian,
                            &format!(
                                "OAuth process finished with exit code {code}. If authorization succeeded, test the site with Simulate only."
                            ),
                            &format!(
                                "Proses OAuth selesai dengan kode {code}. Jika otorisasi berhasil, uji situs memakai Hanya simulasi."
                            ),
                        )
                    ),
                );
                if let Ok(mut app) = done_app.lock() {
                    // Identity by process handle, not site name: a stop and
                    // immediate restart for the same site must not clear the
                    // NEW process from the old waiter.
                    let ours = app
                        .composer_stage2
                        .oauth
                        .as_ref()
                        .is_some_and(|oauth| Arc::ptr_eq(&oauth.process, &waited));
                    if ours {
                        app.composer_stage2.oauth = None;
                    }
                    sync_oauth_props(&window, &app);
                }
            }
        });
    });
    refresh_preview(window, &mut app);
}

/// Send the authorization response (Python `send_oauth_response`).
pub fn send_oauth_response(window: &AppWindow, app_arc: &Arc<Mutex<App>>) {
    let indonesian = window.get_indonesian();
    let props = global(window);
    let response = props.get_oauth_response_text().to_string();
    if response.trim().is_empty() {
        return;
    }
    let (site, stdin_handle) = {
        let Ok(app) = app_arc.lock() else {
            return;
        };
        match &app.composer_stage2.oauth {
            Some(oauth) => (oauth.site.clone(), Arc::clone(&oauth.stdin)),
            None => return,
        }
    };
    match oauth_send_plan(&site, &response, indonesian) {
        Ok(OAuthSend::PixivCode(code)) => {
            let written = match stdin_handle.lock() {
                Ok(mut stdin) => match stdin.as_mut() {
                    Some(writer) => writer
                        .write_all(format!("{code}\n").as_bytes())
                        .and_then(|()| writer.flush())
                        .map_err(|error| gdl_core::redact_sensitive_text(&error.to_string())),
                    None => Err("OAuth stdin unavailable".to_owned()),
                },
                Err(_) => Err("OAuth stdin unavailable".to_owned()),
            };
            match written {
                Ok(()) => {
                    props.set_oauth_response_text(String::new().into());
                    append_oauth_status(
                        window,
                        &format!(
                            "{}\n",
                            tr(
                                indonesian,
                                "Pixiv code sent to gallery-dl.",
                                "Code Pixiv dikirim ke gallery-dl."
                            )
                        ),
                    );
                }
                Err(error) => append_oauth_status(window, &format!("{error}\n")),
            }
        }
        Ok(OAuthSend::Callback(url)) => {
            props.set_oauth_response_text(String::new().into());
            spawn_and_post(
                window,
                app_arc,
                move || perform_local_callback_get(&url),
                |window, _app, result| {
                    let indonesian = window.get_indonesian();
                    let line = match result {
                        Ok(()) => tr(
                            indonesian,
                            "Local callback delivered to gallery-dl.",
                            "Callback lokal dikirim ke gallery-dl.",
                        ),
                        Err(_) => tr(
                            indonesian,
                            "Local callback failed; check that OAuth is still waiting.",
                            "Callback lokal gagal; periksa apakah OAuth masih menunggu.",
                        ),
                    };
                    append_oauth_status(window, &format!("{line}\n"));
                },
            );
        }
        Err(error) => append_oauth_status(window, &format!("{error}\n")),
    }
}

/// Copy the OAuth command (Python `copy_oauth_command`).
pub fn copy_oauth_command(window: &AppWindow, app_arc: &Arc<Mutex<App>>) {
    let Ok(mut app) = app_arc.lock() else {
        return;
    };
    let indonesian = window.get_indonesian();
    let site = app
        .composer_stage2
        .oauth_argv_override_site
        .as_deref()
        .unwrap_or_else(|| oauth_selected_site(window));
    let instance = global(window).get_oauth_instance_text().to_string();
    let result = app.composer_stage2.oauth_argv_override.clone().map_or_else(
        || {
            oauth_argv(
                &app.controller.gdl_cmd,
                app.controller.config_path.as_deref(),
                site,
                &instance,
            )
        },
        Ok,
    );
    match result {
        Ok(argv) => {
            let command = argv
                .iter()
                .map(|part| gdl_core::quote_arg_for_preview(part))
                .collect::<Vec<_>>()
                .join(" ");
            match copy_to_clipboard(&command) {
                Ok(()) => show_message_at(
                    window,
                    &mut app,
                    "OAuth",
                    &tr(
                        indonesian,
                        "OAuth command copied.",
                        "Command OAuth disalin.",
                    ),
                ),
                Err(error) => show_message_at(
                    window,
                    &mut app,
                    "OAuth",
                    &format!(
                        "{}\n\n{command}",
                        tr(
                            indonesian,
                            &format!("Clipboard unavailable ({error}). Command:"),
                            &format!("Clipboard tidak tersedia ({error}). Command:")
                        )
                    ),
                ),
            }
        }
        Err(error) => show_message_at(window, &mut app, "OAuth", &error),
    }
}

// ---------------------------------------------------------------------------
// Guided Link Builder embed (Python `LinkBuilder` in the job card).
// Shares `App::link_builder` with the standalone dialog; drafts are
// kept per (site, mode) by `pages::link_builder`.
// ---------------------------------------------------------------------------

/// Pull embedded-builder props into the shared state (storing the
/// previous draft first, like the standalone pull).
fn pull_embedded_link_builder(window: &AppWindow, app: &mut App) {
    let props = global(window);
    let indonesian = window.get_indonesian();
    // Pull the visible fields while the OLD key is still active, then save
    // that draft; storing after the switch polluted the new site's draft.
    app.link_builder.fields = [
        props.get_lb_field1_text().to_string(),
        props.get_lb_field2_text().to_string(),
        props.get_lb_field3_text().to_string(),
    ];
    app.link_builder.batch = props.get_lb_batch();
    app.link_builder.batch_text = props.get_lb_batch_text().to_string();
    crate::pages::link_builder::store_draft(&mut app.link_builder);
    let sites = crate::pages::link_builder::site_options(indonesian);
    let site_index = bounded_index(props.get_lb_site_index(), sites.len());
    app.link_builder.site_key = sites
        .get(site_index)
        .map_or_else(String::new, |(key, _)| key.clone());
    let modes = crate::pages::link_builder::mode_options(&app.link_builder.site_key, indonesian);
    let mode_index = bounded_index(props.get_lb_mode_index(), modes.len());
    app.link_builder.mode_key = modes
        .get(mode_index)
        .map_or_else(|| "url".to_owned(), |(key, _)| key.clone());
}

/// Push shared state into the embedded-builder props (syncing the
/// recipe preview first).
fn push_embedded_link_builder(window: &AppWindow, app: &mut App) {
    let indonesian = window.get_indonesian();
    crate::pages::link_builder::sync_state(&mut app.link_builder, indonesian);
    let props = global(window);
    let sites = crate::pages::link_builder::site_options(indonesian);
    let site_labels: Vec<slint::SharedString> = sites
        .iter()
        .map(|(_, label)| label.clone().into())
        .collect();
    let site_index = sites
        .iter()
        .position(|(key, _)| key == &app.link_builder.site_key)
        .unwrap_or(0);
    props.set_lb_site_model(slint::ModelRc::new(slint::VecModel::from(site_labels)));
    props.set_lb_site_index(site_index as i32);
    let modes = crate::pages::link_builder::mode_options(&app.link_builder.site_key, indonesian);
    let mode_labels: Vec<slint::SharedString> = modes
        .iter()
        .map(|(_, label)| label.clone().into())
        .collect();
    let mode_index = modes
        .iter()
        .position(|(key, _)| key == &app.link_builder.mode_key)
        .unwrap_or(0);
    props.set_lb_mode_model(slint::ModelRc::new(slint::VecModel::from(mode_labels)));
    props.set_lb_mode_index(mode_index as i32);
    let specs = crate::pages::link_builder::field_specs(
        &app.link_builder.site_key,
        &app.link_builder.mode_key,
        indonesian,
    );
    let set_field = |which: usize, props: &ComposerProps<'_>, app: &App| {
        let label: slint::SharedString = specs
            .get(which)
            .map(|spec| spec.0.clone().into())
            .unwrap_or_default();
        let placeholder: slint::SharedString = specs
            .get(which)
            .map(|spec| spec.1.clone().into())
            .unwrap_or_default();
        let visible = specs.len() > which;
        let text: slint::SharedString = app.link_builder.fields[which].clone().into();
        match which {
            0 => {
                props.set_lb_field1_label(label);
                props.set_lb_field1_placeholder(placeholder);
                props.set_lb_field1_text(text);
            }
            1 => {
                props.set_lb_field2_label(label);
                props.set_lb_field2_placeholder(placeholder);
                props.set_lb_field2_visible(visible);
                props.set_lb_field2_text(text);
            }
            _ => {
                props.set_lb_field3_label(label);
                props.set_lb_field3_placeholder(placeholder);
                props.set_lb_field3_visible(visible);
                props.set_lb_field3_text(text);
            }
        }
    };
    set_field(0, &props, app);
    set_field(1, &props, app);
    set_field(2, &props, app);
    props.set_lb_batch(app.link_builder.batch);
    props.set_lb_batch_text(app.link_builder.batch_text.clone().into());
    props.set_lb_preview_text(app.link_builder.preview.clone().into());
    props.set_lb_note_text(app.link_builder.note.clone().into());
    props.set_lb_help_text(
        crate::pages::link_builder::help_text(
            &app.link_builder.site_key,
            &app.link_builder.mode_key,
            indonesian,
        )
        .into(),
    );
    let has_links = !app.link_builder.preview.trim().is_empty()
        && !app.link_builder.note.contains("Fill")
        && !app.link_builder.note.contains("Isi kolom")
        && !app.link_builder.note.contains("Line ")
        && !app.link_builder.note.contains("Baris ");
    props.set_lb_can_add(has_links);
}

/// Generated guided links from the shared state (Python
/// `generated_links`); empty when no guided input is active.
fn guided_links_for_queue(window: &AppWindow, app: &mut App) -> Result<Vec<String>, String> {
    pull_embedded_link_builder(window, app);
    if !guided_links_active(&app.link_builder) {
        return Ok(Vec::new());
    }
    let state = &app.link_builder;
    crate::pages::link_builder::build_links(
        &state.site_key,
        &state.mode_key,
        &state.fields,
        &state.batch_text,
        state.batch,
        window.get_indonesian(),
    )
}

/// Prepared URLs merged with guided links (Python `ensure_urls`
/// guided branch).  Rewrites the prepared-links text like Python.
fn prepared_urls_with_guided(
    window: &AppWindow,
    app: &mut App,
    config_only: bool,
    indonesian: bool,
) -> Result<Vec<String>, String> {
    let text = global(window).get_urls_text().to_string();
    if !config_only {
        let guided = guided_links_for_queue(window, app)?;
        if !guided.is_empty() || guided_links_active(&app.link_builder) {
            let merged = collect_prepared_urls(&text, &guided, indonesian)?;
            global(window).set_urls_text(merged.join("\n").into());
            return Ok(merged);
        }
    }
    let urls = ensure_urls(&text, indonesian)?;
    global(window).set_urls_text(urls.join("\n").into());
    Ok(urls)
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
    match app.composer_stage2.config_value_mode {
        ConfigValueMode::Generated => {
            // Pending until Apply (Python `mark_change` snapshot).
            let ack = global(window).get_studio_detail_ack();
            app.composer_stage2.generated_pending.insert(
                (site.clone(), key.clone()),
                GeneratedPending {
                    kind: PendingKind::Structured(Box::new(state.clone())),
                    ack,
                },
            );
            let secret = state
                .value()
                .is_ok_and(|value| gdl_config::contains_config_secrets(&value));
            if secret {
                global(window).set_studio_detail_ack_visible(true);
            }
            app.editor_config_value = Some(state);
            sync_generated_status(window, &app);
            return;
        }
        ConfigValueMode::Reference => {
            app.editor_config_value = Some(state.clone());
            mark_reference_dirty_structured(window, &mut app, &state);
            return;
        }
        ConfigValueMode::Draft => {}
    }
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
        PostprocessorChange, apply_change, postprocessor_actions,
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
                // into the editor config; mirror them into the draft,
                // then open the full postprocessor catalog (Python
                // `open_postprocessor_catalog` via the reference tab).
                if let Some(config_map) = state_config.as_object()
                    && let Ok((actions, _)) = postprocessor_actions(config_map, site)
                {
                    let path = path_for(site);
                    if actions.is_empty() {
                        record_removal(app, path);
                    } else {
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
                open_postprocessor_catalog(window, app, site, name, *row);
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
    let extra_key_text = props.get_extra_secret_key_text().trim().to_owned();
    let extra_key = if extra_key_text.is_empty() {
        EXTRA_SECRET_KEYS[bounded_index(props.get_extra_secret_index(), EXTRA_SECRET_KEYS.len())]
            .to_owned()
    } else {
        extra_key_text
    };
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
        path_overrides: app.composer_stage2.path_overrides.clone(),
        path_removals: app.composer_stage2.path_removals.clone(),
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
    props.set_extra_secret_key_text(state.extra_auth_key.clone().into());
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
    let pairs: Vec<ComposerSitePair> = rows
        .chunks(2)
        .filter_map(|pair| {
            let left = pair.first()?;
            // An odd result count (e.g. a search matching 5 sites) must not
            // drop the tail: pad the pair with an empty right slot instead.
            let right = pair.get(1);
            Some(ComposerSitePair {
                left_key: left.key.clone(),
                left_label: left.label.clone(),
                left_selected: left.selected,
                right_key: right.map(|row| row.key.clone()).unwrap_or_default(),
                right_label: right.map(|row| row.label.clone()).unwrap_or_default(),
                right_selected: right.is_some_and(|row| row.selected),
            })
        })
        .collect();
    props.set_site_pair_model(slint::ModelRc::new(slint::VecModel::from(pairs)));
    props.set_site_model(slint::ModelRc::new(slint::VecModel::from(rows)));
}

/// Recompute and publish all Preview-tab texts (Python `refresh_preview`).
pub fn refresh_preview(window: &AppWindow, app: &mut App) {
    // The OAuth-site combo is the only writer of its index. Mirror a user
    // change into the auth-site combo, but only when the OAuth index itself
    // changed: a change made in the auth-site combo must win instead of
    // being reverted on the next refresh (Python wires both directions).
    {
        let props = global(window);
        if app.composer_auth_method == "oauth"
            && props.get_auth_method_index() == index_of(&AUTH_METHODS, "oauth")
        {
            let oauth_raw = props.get_oauth_site_index();
            if app.composer_last_oauth_index != Some(oauth_raw) {
                app.composer_last_oauth_index = Some(oauth_raw);
                let oauth_index = bounded_index(oauth_raw, OAUTH_SITE_CHOICES.len());
                let categories = auth_site_categories("oauth", &site_catalog());
                if let Some(index) = categories
                    .iter()
                    .position(|category| category == OAUTH_SITE_CHOICES[oauth_index])
                    && props.get_auth_site_index() != index as i32
                {
                    props.set_auth_site_index(index as i32);
                }
            }
        }
    }
    let vm = view_model_from_window(window, app);
    sync_auth_site_combo(window, app, &vm);
    // Re-read category-sensitive state after combo sync.
    let vm = view_model_from_window(window, app);
    let props = global(window);
    let indonesian = window.get_indonesian();
    let cookies_check = if vm.auth_method == "file" && !vm.state.cookies_file.trim().is_empty() {
        let path = vm.state.cookies_file.trim().to_owned();
        let stamp = std::fs::metadata(&path)
            .ok()
            .map_or_else(String::new, |meta| {
                format!("{}:{:?}", meta.len(), meta.modified().ok())
            });
        let key = (path, stamp);
        match &app.composer_cookies_check {
            Some((cached, result)) if cached == &key => result.clone(),
            _ => {
                let (valid, message) = gdl_core::validate_cookies_txt(&key.0);
                let result = if valid { None } else { Some(message) };
                app.composer_cookies_check = Some((key, result.clone()));
                result
            }
        }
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
    sync_oauth_props(window, app);
    push_embedded_link_builder(window, app);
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
    props.set_extra_secret_key_text(String::new().into());
    props.set_credential_ack(false);
    props.set_studio_open(false);
    props.set_studio_tab_index(0);
    props.set_studio_goal_index(0);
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
    // Fresh stage-2 state per dialog open (Python builds fresh widgets
    // and a fresh OAuth process object per open).
    stop_oauth_process(&mut app);
    app.composer_stage2 = Stage2State::default();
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
        path_overrides: Vec::new(),
        path_removals: Vec::new(),
    };
    apply_to_window(window, &vm);
    sync_example_picker(window);
    app.composer_loaded_state = Some(vm.state.clone());
    refresh_preview(window, &mut app);
    app.controller.append_log("[composer] opened");
    window.set_composer_config_only(config_only);
    window.set_show_composer(true);
}

/// Open the existing Login & Cookies OAuth controls for a saved profile.
/// `argv` is prepared by gdl_manage and already contains that profile's
/// isolated cache arguments.
pub fn open_account_oauth(
    window: &AppWindow,
    app_arc: &Arc<Mutex<App>>,
    argv: Vec<String>,
    site: &str,
) {
    let Some(site_index) = OAUTH_SITE_CHOICES.iter().position(|choice| *choice == site) else {
        return;
    };
    let already_open = window.get_show_composer();
    open_composer(window, app_arc, false);
    if !window.get_show_composer() {
        return;
    }
    let props = window.global::<ComposerProps>();
    activate_logical_tab(&props, TAB_AUTH);
    props.set_auth_method_index(index_of(&AUTH_METHODS, "oauth"));
    props.set_oauth_site_index(site_index as i32);
    if let Ok(mut app) = app_arc.lock() {
        app.composer_stage2.oauth_argv_override = Some(argv);
        app.composer_stage2.oauth_argv_override_site = Some(site.to_owned());
        app.composer_auth_method = "oauth".to_owned();
        app.composer_auth_category = site.to_owned();
        sync_oauth_props(window, &app);
        if !already_open {
            window.set_show_manage(false);
        }
    }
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

fn open_studio(window: &AppWindow, app: &mut App) {
    open_studio_for(window, app, None);
}

/// Open the studio (Python `open_site_config_studio`): generated form,
/// editor tabs, reference, archive, advanced, and review all sync
/// against the shared draft.
pub(crate) fn open_studio_for(window: &AppWindow, app: &mut App, preferred_site: Option<&str>) {
    let props = global(window);
    let catalog = site_catalog();
    let preferred = preferred_site
        .filter(|site| catalog.iter().any(|name| name == site))
        .map(str::to_owned)
        .unwrap_or_else(|| preferred_studio_site(&app.composer_selected_sites, &catalog));
    let shared: Vec<slint::SharedString> = catalog.iter().map(|site| site.clone().into()).collect();
    props.set_studio_site_model(slint::ModelRc::new(slint::VecModel::from(shared.clone())));
    props.set_studio_site_value(preferred.clone().into());
    props.set_arch_site_model(slint::ModelRc::new(slint::VecModel::from(shared.clone())));
    props.set_arch_site_value(
        if catalog.iter().any(|site| site == "kemono") {
            "kemono"
        } else {
            preferred.as_str()
        }
        .to_owned()
        .into(),
    );
    props.set_adv_site_model(slint::ModelRc::new(slint::VecModel::from(shared)));
    props.set_adv_site_value(
        if catalog.iter().any(|site| site == "pixiv") {
            "pixiv"
        } else {
            preferred.as_str()
        }
        .to_owned()
        .into(),
    );
    // Reference site combo: shared (all websites) first, then catalog.
    let indonesian = window.get_indonesian();
    let mut ref_sites = vec![String::new()];
    ref_sites.extend(catalog.iter().cloned());
    app.composer_stage2.ref_sites = ref_sites;
    let mut ref_labels: Vec<slint::SharedString> = vec![
        tr(
            indonesian,
            "All websites (shared setting)",
            "Semua situs (pengaturan bersama)",
        )
        .into(),
    ];
    ref_labels.extend(catalog.iter().map(|site| site.clone().into()));
    props.set_ref_site_model(slint::ModelRc::new(slint::VecModel::from(ref_labels)));
    props.set_ref_site_index(0);
    props.set_studio_tab_index(0);
    init_all_studio_editors(window, app);
    sync_generated_status(window, app);
    // Saved-action summary (stage-1 studio status behaviour).
    {
        let merged = merged_studio_config(app);
        if let Some(config_map) = merged.as_object() {
            let with_actions = crate::pages::editor_postprocessor::sites_with_actions(config_map);
            if !with_actions.is_empty() {
                let current = props.get_studio_status_text().to_string();
                props.set_studio_status_text(
                    format!(
                        "{current} {}",
                        tr(
                            indonesian,
                            &format!("Saved postprocessors: {}.", with_actions.join(", ")),
                            &format!("Postprocessor tersimpan: {}.", with_actions.join(", ")),
                        )
                    )
                    .into(),
                );
            }
        }
    }
    let first = first_visible_generated_key(window, app);
    if !first.is_empty() {
        select_generated_option(window, app, &first);
    }
    reload_reference(window, app, true);
    sync_archive_fields(window, app);
    sync_advanced_visibility(window);
    sync_studio_review(window, app);
    props.set_studio_open(true);
}

/// Studio site/search change (dialog callback).
pub fn on_studio_changed(window: &AppWindow, app_arc: &Arc<Mutex<App>>, site: &str) {
    let props = global(window);
    props.set_studio_site_value(site.to_owned().into());
    let Ok(mut app) = app_arc.lock() else {
        return;
    };
    let site_changed = app.composer_studio_site != site;
    if site_changed {
        // A new website reloads every editor (Python `reload`); search
        // typing keeps in-progress edits untouched.
        init_all_studio_editors(window, &mut app);
    }
    sync_generated_status(window, &app);
    reselect_generated_visible(window, &mut app);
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

fn config_save_guard(
    vm: &ComposerViewModel,
    active_workers: usize,
    indonesian: bool,
) -> Option<String> {
    if active_workers > 0 {
        return Some(tr(
            indonesian,
            "Wait for the current download to finish before changing the config.",
            "Tunggu unduhan selesai sebelum mengubah config.",
        ));
    }
    if !vm.state.cookies_file.is_empty() {
        let (valid, message) = gdl_core::validate_cookies_txt(&vm.state.cookies_file);
        if !valid {
            return Some(message);
        }
    }
    credential_save_error(vm, indonesian)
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
            let urls = match prepared_urls_with_guided(
                window,
                &mut app,
                props.get_config_only(),
                indonesian,
            ) {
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
            let mut vm = view_model_from_window(window, &app);
            vm.state.urls = urls;
            if !vm.state.cookies_file.is_empty() {
                let (valid, message) = gdl_core::validate_cookies_txt(&vm.state.cookies_file);
                if !valid {
                    activate_logical_tab(&props, TAB_AUTH);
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
                    if let Some(error) = credential_save_error(&vm, indonesian) {
                        activate_logical_tab(&global(window), TAB_AUTH);
                        show_message_at(
                            window,
                            &mut app,
                            &tr(indonesian, "Save config failed", "Simpan config gagal"),
                            &error,
                        );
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
            // Accepting the dialog cleans up the OAuth child (Python
            // `dlg.finished` -> `cleanup_oauth`).
            stop_oauth_process(&mut app);
            window.set_show_composer(false);
            refresh_preview(window, &mut app);
        }
        "composer-copy" => {
            let Ok(mut app) = app_arc.lock() else {
                return true;
            };
            let indonesian = window.get_indonesian();
            let config_only = global(window).get_config_only();
            let urls = match prepared_urls_with_guided(window, &mut app, config_only, indonesian) {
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
            let mut vm = view_model_from_window(window, &app);
            vm.state.urls = urls;
            // Python `copy_commands` copies the unredacted command
            // lines (argv never carries secret values by construction).
            let text =
                command_lines(&vm.state, app.controller.config_path.as_deref(), false).join("\n");
            match copy_to_clipboard(&text) {
                Ok(()) => {
                    app.controller
                        .append_log("[composer] command copied to clipboard");
                    show_message_at(
                        window,
                        &mut app,
                        &tr(indonesian, "Download Composer", "Perancang Download"),
                        &tr(indonesian, "Command copied.", "Command disalin."),
                    );
                }
                Err(error) => show_message_at(
                    window,
                    &mut app,
                    &tr(indonesian, "Download Composer", "Perancang Download"),
                    &format!(
                        "{}\n\n{text}",
                        tr(
                            indonesian,
                            &format!("Clipboard unavailable ({error}). Command:"),
                            &format!("Clipboard tidak tersedia ({error}). Command:")
                        )
                    ),
                ),
            }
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
                    activate_logical_tab(&global(window), TAB_AUTH);
                    show_message_at(window, &mut app, "cookies.txt", &message);
                    return true;
                }
            }
            if let Some(error) = credential_save_error(&vm, indonesian) {
                activate_logical_tab(&global(window), TAB_AUTH);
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
            // Disk IO and the config backup stay off the GUI thread.
            let target_text = target.to_string_lossy().into_owned();
            let target_for_write = target;
            let done_state = vm.state.clone();
            drop(app);
            spawn_and_post(
                window,
                app_arc,
                move || write_config_text(&target_for_write, &json_text),
                move |window, app, result| match result {
                    Ok(backup) => {
                        if let Some(path) = &backup {
                            app.controller.append_log(&format!(
                                "[config] backup created: {}",
                                path.display()
                            ));
                        }
                        app.controller.config_path = Some(target_text.clone());
                        window.set_config_path_text(target_text.clone().into());
                        global(window).set_config_path_text(target_text.clone().into());
                        app.composer_existing_config = proposed;
                        app.composer_config_error = None;
                        app.composer_loaded_state = Some(done_state);
                        global(window).set_scope_index(1);
                        refresh_preview(window, app);
                        show_message_at(
                            window,
                            app,
                            "Config",
                            &tr(
                                indonesian,
                                &format!("Saved:\n{target_text}"),
                                &format!("Tersimpan:\n{target_text}"),
                            ),
                        );
                    }
                    Err(error) => show_message_at(
                        window,
                        app,
                        &tr(indonesian, "Save config failed", "Simpan config gagal"),
                        &error,
                    ),
                },
            );
            return true;
        }
        "composer-save-as" => {
            let (target_hint, json_text, vm, indonesian) = {
                let Ok(mut app) = app_arc.lock() else {
                    return true;
                };
                let indonesian = window.get_indonesian();
                let vm = view_model_from_window(window, &app);
                if let Some(error) =
                    config_save_guard(&vm, app.controller.active_workers, indonesian)
                {
                    activate_logical_tab(&global(window), TAB_AUTH);
                    show_message_at(window, &mut app, "Save config failed", &error);
                    return true;
                }
                let proposed = proposed_config(&vm);
                (
                    config_target_for(&app),
                    format!(
                        "{}\n",
                        serde_json::to_string_pretty(&proposed).unwrap_or_else(|_| "{}".to_owned())
                    ),
                    vm,
                    indonesian,
                )
            };
            let hint = target_hint.to_string_lossy().into_owned();
            let check_app = Arc::clone(app_arc);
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
                            let active_workers = check_app
                                .lock()
                                .map(|app| app.controller.active_workers)
                                .unwrap_or(usize::MAX);
                            if let Some(error) = config_save_guard(&vm, active_workers, indonesian)
                            {
                                return Some((path, Some(error)));
                            }
                            let save_text = if path.exists() {
                                let target_text = path.to_string_lossy().into_owned();
                                let (existing, load_error) =
                                    gdl_composer::read_json_config(Some(&target_text), false);
                                if let Some(error) = load_error {
                                    return Some((path, Some(error)));
                                }
                                let mut target_vm = vm.clone();
                                target_vm.existing = existing;
                                let answer = rfd::MessageDialog::new()
                                    .set_title(tr(indonesian, "Update config", "Perbarui config"))
                                    .set_description(tr(
                                        indonesian,
                                        &format!("Merge Composer settings into:\n{}\n\nUnknown options are preserved and a backup is created. Config and backup may contain login secrets in plain text. Continue?", path.display()),
                                        &format!("Gabungkan pengaturan Composer ke:\n{}\n\nOpsi yang tidak dikelola tetap dipertahankan dan backup dibuat. Config dan backup dapat berisi secret login dalam bentuk teks biasa. Lanjutkan?", path.display()),
                                    ))
                                    .set_buttons(rfd::MessageButtons::YesNo)
                                    .show();
                                if answer != rfd::MessageDialogResult::Yes {
                                    return None;
                                }
                                let proposed = proposed_config(&target_vm);
                                format!(
                                    "{}\n",
                                    serde_json::to_string_pretty(&proposed)
                                        .unwrap_or_else(|_| "{}".to_owned())
                                )
                            } else {
                                json_text
                            };
                            match write_config_text(&path, &save_text) {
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
                    reset_composer_drafts(app);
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
            reset_composer_drafts(&mut app);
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
            activate_logical_tab(&props, TAB_DOWNLOAD);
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
                    props.set_extra_secret_key_text(String::new().into());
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
        "composer-close" => {
            // Dialog Close button (Python `dlg.finished` cleanup).
            if let Ok(mut app) = app_arc.lock() {
                stop_oauth_process(&mut app);
            }
        }
        "composer-close-studio" => {
            global(window).set_studio_open(false);
        }
        "composer-studio-apply" => {
            // Footer "Keep draft & return" (Python `finish_site_studio`):
            // pending generated/reference edits apply first.
            let Ok(mut app) = app_arc.lock() else {
                return true;
            };
            match apply_all_pending(window, &mut app) {
                Ok(()) => {
                    global(window).set_studio_open(false);
                    app.controller
                        .append_log("[studio] site settings applied to draft");
                    refresh_preview(window, &mut app);
                }
                Err(error) => {
                    let indonesian = window.get_indonesian();
                    show_message_at(
                        window,
                        &mut app,
                        &tr(indonesian, "Check this setting", "Periksa pengaturan ini"),
                        &error,
                    );
                }
            }
        }
        "composer-studio-save-config" => {
            let pending_result = {
                let Ok(mut app) = app_arc.lock() else {
                    return true;
                };
                apply_all_pending(window, &mut app)
            };
            match pending_result {
                Ok(()) => {
                    global(window).set_studio_open(false);
                    return handle_composer_action(window, app_arc, "composer-save");
                }
                Err(error) => {
                    let Ok(mut app) = app_arc.lock() else {
                        return true;
                    };
                    let indonesian = window.get_indonesian();
                    show_message_at(
                        window,
                        &mut app,
                        &tr(indonesian, "Check this setting", "Periksa pengaturan ini"),
                        &error,
                    );
                }
            }
        }
        "composer-studio-apply-generated" => {
            let Ok(mut app) = app_arc.lock() else {
                return true;
            };
            let site = studio_site(window);
            if let Err(error) = apply_generated_for_site(window, &mut app, &site) {
                let indonesian = window.get_indonesian();
                show_message_at(
                    window,
                    &mut app,
                    &tr(indonesian, "Check this setting", "Periksa pengaturan ini"),
                    &error,
                );
            }
        }
        "composer-studio-discard" => {
            if let Ok(mut app) = app_arc.lock() {
                discard_studio_draft(window, &mut app);
            }
        }
        "composer-studio-tab-review" => {
            let Ok(mut app) = app_arc.lock() else {
                return true;
            };
            match apply_all_pending(window, &mut app) {
                Ok(()) => {
                    sync_studio_review(window, &app);
                    refresh_preview(window, &mut app);
                }
                Err(error) => {
                    global(window).set_studio_tab_index(0);
                    let indonesian = window.get_indonesian();
                    show_message_at(
                        window,
                        &mut app,
                        &tr(indonesian, "Check this setting", "Periksa pengaturan ini"),
                        &error,
                    );
                }
            }
        }
        "composer-studio-goal" => {
            let Ok(mut app) = app_arc.lock() else {
                return true;
            };
            if global(window).get_studio_goal_index() == 5 {
                global(window).set_studio_tab_index(1);
                init_postprocessor_editor(window, &mut app);
            } else {
                sync_generated_status(window, &app);
                reselect_generated_visible(window, &mut app);
            }
        }
        "composer-studio-option-selected" => {
            let Ok(mut app) = app_arc.lock() else {
                return true;
            };
            let key = global(window).get_studio_selected_key().to_string();
            if !key.is_empty() {
                select_generated_option(window, &mut app, &key);
            }
        }
        "composer-studio-detail-bool" => {
            if let Ok(mut app) = app_arc.lock() {
                let flag = global(window).get_studio_detail_bool();
                store_generated_pending(window, &mut app, PendingKind::Value(Value::Bool(flag)));
            }
        }
        "composer-studio-detail-choice" => {
            if let Ok(mut app) = app_arc.lock() {
                let index = bounded_index(
                    global(window).get_studio_detail_choice_index(),
                    app.composer_stage2.generated_choices.len(),
                );
                if let Some(value) = app.composer_stage2.generated_choices.get(index).cloned() {
                    store_generated_pending(window, &mut app, PendingKind::Value(value));
                }
            }
        }
        "composer-studio-detail-choice-custom" => {
            if let Ok(mut app) = app_arc.lock() {
                let text = global(window).get_studio_detail_choice_text().to_string();
                if !text.trim().is_empty() {
                    store_generated_pending(
                        window,
                        &mut app,
                        PendingKind::Value(Value::String(text)),
                    );
                }
            }
        }
        "composer-studio-checklist-toggle" => {
            if let Ok(mut app) = app_arc.lock() {
                let props = global(window);
                let index = props.get_studio_checklist_toggle_index().max(0) as usize;
                let checked = props.get_studio_checklist_toggle_value();
                if let Some(slot) = app.composer_stage2.checklist_checked.get_mut(index) {
                    *slot = checked;
                }
                let selected: Vec<Value> = app
                    .composer_stage2
                    .checklist_values
                    .iter()
                    .zip(app.composer_stage2.checklist_checked.iter())
                    .filter(|(_, on)| **on)
                    .map(|(value, _)| Value::String(value.clone()))
                    .collect();
                store_generated_pending(
                    window,
                    &mut app,
                    PendingKind::Value(Value::Array(selected)),
                );
            }
        }
        "composer-studio-detail-text" => {
            if let Ok(mut app) = app_arc.lock() {
                let text = global(window).get_studio_detail_text().to_string();
                store_generated_pending(window, &mut app, PendingKind::Raw(text));
            }
        }
        "composer-studio-detail-ack" => {
            if let Ok(mut app) = app_arc.lock() {
                let props = global(window);
                let key = props.get_studio_selected_key().to_string();
                let site = studio_site(window);
                if let Some(edit) = app.composer_stage2.generated_pending.get_mut(&(site, key)) {
                    edit.ack = props.get_studio_detail_ack();
                }
            }
        }
        "composer-studio-detail-remove" => {
            if let Ok(mut app) = app_arc.lock() {
                remove_generated_option(window, &mut app);
            }
        }
        "composer-studio-detail-browse" => {
            let props = global(window);
            let key = props.get_studio_selected_key().to_string();
            let is_archive = key == "archive";
            let start = props.get_studio_detail_text().to_string();
            spawn_and_post(
                window,
                app_arc,
                move || {
                    if is_archive {
                        rfd::FileDialog::new()
                            .set_title("Choose download history file")
                            .set_file_name(if start.trim().is_empty() {
                                "archive.sqlite3"
                            } else {
                                &start
                            })
                            .add_filter("SQLite", &["sqlite3", "sqlite", "db"])
                            .save_file()
                    } else {
                        rfd::FileDialog::new()
                            .set_title("Choose download folder")
                            .set_directory(if start.trim().is_empty() { "." } else { &start })
                            .pick_folder()
                    }
                },
                |window, app, picked| {
                    if let Some(path) = picked {
                        let text = path.to_string_lossy().into_owned();
                        global(window).set_studio_detail_text(text.clone().into());
                        store_generated_pending(window, app, PendingKind::Raw(text));
                    }
                },
            );
        }
        "composer-ref-reload" => {
            let Ok(mut app) = app_arc.lock() else {
                return true;
            };
            reload_reference(window, &mut app, true);
        }
        "composer-ref-row" => {
            let Ok(mut app) = app_arc.lock() else {
                return true;
            };
            load_reference_editor(window, &mut app);
        }
        "composer-ref-site" => {
            let Ok(mut app) = app_arc.lock() else {
                return true;
            };
            global(window).set_ref_subcategory_text(String::new().into());
            let site = ref_site_name(window, &app);
            rebuild_ref_page_types(window, &mut app, &site);
            load_reference_editor(window, &mut app);
        }
        "composer-ref-pagetype" => {
            // Python: page-type selection copies into the subcategory
            // field, then the editor reloads for the new path.
            let Ok(mut app) = app_arc.lock() else {
                return true;
            };
            let props = global(window);
            let index = bounded_index(
                props.get_ref_page_type_index(),
                app.composer_stage2.ref_page_type_values.len(),
            );
            let value = app
                .composer_stage2
                .ref_page_type_values
                .get(index)
                .cloned()
                .unwrap_or_default();
            props.set_ref_subcategory_text(value.into());
            load_reference_editor(window, &mut app);
        }
        "composer-ref-target" => {
            let Ok(mut app) = app_arc.lock() else {
                return true;
            };
            load_reference_editor(window, &mut app);
        }
        "composer-ref-type" | "composer-ref-value" | "composer-ref-ack" => {
            let Ok(mut app) = app_arc.lock() else {
                return true;
            };
            mark_reference_dirty(window, &mut app);
        }
        "composer-ref-choice" => {
            let Ok(mut app) = app_arc.lock() else {
                return true;
            };
            let props = global(window);
            let index = props.get_ref_choice_index();
            if index > 0
                && let Some(value) = app
                    .composer_stage2
                    .ref_choices
                    .get((index - 1) as usize)
                    .cloned()
            {
                let kind = match &value {
                    Value::Bool(_) => "boolean",
                    Value::Number(number) if number.is_i64() || number.is_u64() => "integer",
                    Value::Number(_) => "number",
                    Value::Null => "null",
                    _ => "text",
                };
                props.set_ref_type_index(typed_kind_index(kind));
                props.set_ref_value_text(
                    match &value {
                        Value::String(text) => text.clone(),
                        other => other.to_string(),
                    }
                    .into(),
                );
            }
            mark_reference_dirty(window, &mut app);
        }
        "composer-ref-apply" => {
            let Ok(mut app) = app_arc.lock() else {
                return true;
            };
            apply_reference_option(window, &mut app);
        }
        "composer-ref-remove" => {
            let Ok(mut app) = app_arc.lock() else {
                return true;
            };
            remove_reference_option(window, &mut app);
        }
        "composer-ref-docs" => {
            spawn_and_post(
                window,
                app_arc,
                || {
                    let _ =
                        gdl_core::open_path("https://gdl-org.github.io/docs/configuration.html");
                },
                |_window, _app, _result| {},
            );
        }
        "composer-arch-load" => {
            if let Ok(app) = app_arc.lock() {
                sync_archive_fields(window, &app);
            }
        }
        "composer-arch-browse" => {
            let start = global(window).get_arch_path_text().to_string();
            spawn_and_post(
                window,
                app_arc,
                move || {
                    rfd::FileDialog::new()
                        .set_title("Choose site archive database")
                        .set_file_name(if start.trim().is_empty() {
                            "archive.sqlite3"
                        } else {
                            &start
                        })
                        .add_filter("SQLite", &["sqlite3", "sqlite", "db"])
                        .save_file()
                },
                |window, _app, picked| {
                    if let Some(path) = picked {
                        global(window)
                            .set_arch_path_text(path.to_string_lossy().into_owned().into());
                    }
                },
            );
        }
        "composer-arch-apply" => {
            let Ok(mut app) = app_arc.lock() else {
                return true;
            };
            apply_archive_settings(window, &mut app);
        }
        "composer-adv-visibility" => {
            sync_advanced_visibility(window);
        }
        "composer-adv-apply" => {
            let Ok(mut app) = app_arc.lock() else {
                return true;
            };
            apply_advanced_option(window, &mut app);
        }
        "composer-lb-changed" => {
            let Ok(mut app) = app_arc.lock() else {
                return true;
            };
            pull_embedded_link_builder(window, &mut app);
            refresh_preview(window, &mut app);
        }
        "composer-lb-site" => {
            let Ok(mut app) = app_arc.lock() else {
                return true;
            };
            pull_embedded_link_builder(window, &mut app);
            app.link_builder.mode_key.clear();
            app.link_builder.fields = Default::default();
            app.link_builder.batch = false;
            app.link_builder.batch_text.clear();
            crate::pages::link_builder::store_draft(&mut app.link_builder);
            refresh_preview(window, &mut app);
        }
        "composer-lb-mode" => {
            let Ok(mut app) = app_arc.lock() else {
                return true;
            };
            pull_embedded_link_builder(window, &mut app);
            refresh_preview(window, &mut app);
        }
        "composer-lb-example" => {
            let Ok(mut app) = app_arc.lock() else {
                return true;
            };
            pull_embedded_link_builder(window, &mut app);
            let indonesian = window.get_indonesian();
            let specs = crate::pages::link_builder::field_specs(
                &app.link_builder.site_key,
                &app.link_builder.mode_key,
                indonesian,
            );
            for (slot, spec) in app.link_builder.fields.iter_mut().zip(specs.iter()) {
                *slot = spec.2.clone();
            }
            if app.link_builder.batch && !specs.is_empty() {
                app.link_builder.batch_text = specs
                    .iter()
                    .map(|spec| spec.2.as_str())
                    .collect::<Vec<_>>()
                    .join(" | ");
            }
            crate::pages::link_builder::store_draft(&mut app.link_builder);
            refresh_preview(window, &mut app);
        }
        "composer-lb-clear" => {
            let Ok(mut app) = app_arc.lock() else {
                return true;
            };
            app.link_builder.fields = Default::default();
            app.link_builder.batch = false;
            app.link_builder.batch_text.clear();
            crate::pages::link_builder::store_draft(&mut app.link_builder);
            refresh_preview(window, &mut app);
        }
        "composer-lb-paste" => {
            let Ok(mut app) = app_arc.lock() else {
                return true;
            };
            let indonesian = window.get_indonesian();
            match read_clipboard_text() {
                Ok(text) if !text.trim().is_empty() => {
                    let lines: Vec<&str> = text
                        .lines()
                        .filter(|line| !line.trim().is_empty())
                        .collect();
                    app.link_builder.site_key.clear();
                    app.link_builder.mode_key = "url".to_owned();
                    if lines.len() > 1 {
                        app.link_builder.batch = true;
                        app.link_builder.batch_text = text.trim().to_owned();
                    } else {
                        app.link_builder.batch = false;
                        app.link_builder.fields[0] = text.trim().to_owned();
                    }
                    crate::pages::link_builder::store_draft(&mut app.link_builder);
                }
                _ => {
                    app.link_builder.note = tr(
                        indonesian,
                        "Copy a complete website URL first, then paste here.",
                        "Salin tautan situs lengkap terlebih dahulu, lalu tempel di sini.",
                    );
                }
            }
            refresh_preview(window, &mut app);
        }
        "composer-lb-import" => {
            spawn_and_post(
                window,
                app_arc,
                move || {
                    let path = rfd::FileDialog::new()
                        .set_title("Import complete links")
                        .add_filter("Text", &["txt"])
                        .pick_file()?;
                    let text = match std::fs::read_to_string(&path) {
                        Ok(text) => text,
                        Err(error) => {
                            return Some(Err(gdl_core::redact_sensitive_text(&error.to_string())));
                        }
                    };
                    let rows: Vec<(usize, String)> = text
                        .lines()
                        .enumerate()
                        .filter_map(|(index, line)| {
                            let value = line.trim();
                            (!value.is_empty()).then(|| (index + 1, value.to_owned()))
                        })
                        .collect();
                    if rows.is_empty() {
                        return Some(Err("empty".to_owned()));
                    }
                    if rows.len() > 200 {
                        return Some(Err("too-many".to_owned()));
                    }
                    let mut links = Vec::new();
                    for (index, value) in &rows {
                        match gdl_links::validate_url_shape(value) {
                            Ok(url) => {
                                if !links.contains(&url) {
                                    links.push(url);
                                }
                            }
                            Err(error) => {
                                return Some(Err(format!("row:{index}:{error}")));
                            }
                        }
                    }
                    Some(Ok(links))
                },
                |window, app, result| {
                    let Some(result) = result else {
                        return;
                    };
                    let indonesian = window.get_indonesian();
                    match result {
                        Ok(links) => {
                            app.link_builder.site_key.clear();
                            app.link_builder.mode_key = "url".to_owned();
                            app.link_builder.batch = links.len() > 1;
                            app.link_builder.batch_text = links.join("\n");
                            app.link_builder.fields[0] = if links.len() == 1 {
                                links[0].clone()
                            } else {
                                String::new()
                            };
                            crate::pages::link_builder::store_draft(&mut app.link_builder);
                        }
                        Err(error) => {
                            let detail = if error == "empty" {
                                tr(
                                    indonesian,
                                    "The file contains no links.",
                                    "File tidak berisi tautan.",
                                )
                            } else if error == "too-many" {
                                tr(
                                    indonesian,
                                    "Use at most 200 targets per batch",
                                    "Gunakan paling banyak 200 target per batch",
                                )
                            } else if let Some(rest) = error.strip_prefix("row:") {
                                let mut parts = rest.splitn(2, ':');
                                let row = parts.next().unwrap_or("");
                                let message = parts.next().unwrap_or("");
                                format!(
                                    "{}{row}: {message}",
                                    if indonesian { "Baris " } else { "Line " }
                                )
                            } else {
                                error
                            };
                            app.link_builder.note = format!(
                                "{}{detail}",
                                tr(
                                    indonesian,
                                    "Could not import links: ",
                                    "Tidak dapat mengimpor tautan: "
                                )
                            );
                        }
                    }
                    refresh_preview(window, app);
                },
            );
        }
        "composer-lb-export" => {
            let Ok(mut app) = app_arc.lock() else {
                return true;
            };
            pull_embedded_link_builder(window, &mut app);
            let indonesian = window.get_indonesian();
            let state = &app.link_builder;
            let built = crate::pages::link_builder::build_links(
                &state.site_key,
                &state.mode_key,
                &state.fields,
                &state.batch_text,
                state.batch,
                indonesian,
            );
            match built {
                Err(error) => {
                    app.link_builder.note = error;
                    refresh_preview(window, &mut app);
                }
                Ok(links) => {
                    drop(app);
                    spawn_and_post(
                        window,
                        app_arc,
                        move || {
                            let path = rfd::FileDialog::new()
                                .set_title("Export complete links")
                                .set_file_name("links.txt")
                                .add_filter("Text", &["txt"])
                                .save_file()?;
                            let content = links.join("\n") + "\n";
                            let count = links.len();
                            match gdl_core::atomic_write_text(&path, &content) {
                                Ok(()) => Some(Ok(count)),
                                Err(error) => Some(Err(error)),
                            }
                        },
                        |window, app, result| {
                            let Some(result) = result else {
                                return;
                            };
                            let indonesian = window.get_indonesian();
                            app.link_builder.note = match result {
                                Ok(count) => tr(
                                    indonesian,
                                    &format!("Exported {count} unique link(s)."),
                                    &format!("{count} tautan unik berhasil diekspor."),
                                ),
                                Err(error) => format!(
                                    "{}{}",
                                    tr(
                                        indonesian,
                                        "Could not export links: ",
                                        "Tidak dapat mengekspor tautan: "
                                    ),
                                    gdl_core::redact_sensitive_text(&error.to_string())
                                ),
                            };
                            refresh_preview(window, app);
                        },
                    );
                }
            }
        }
        "composer-lb-copy" => {
            let Ok(mut app) = app_arc.lock() else {
                return true;
            };
            pull_embedded_link_builder(window, &mut app);
            let indonesian = window.get_indonesian();
            let state = &app.link_builder;
            match crate::pages::link_builder::build_links(
                &state.site_key,
                &state.mode_key,
                &state.fields,
                &state.batch_text,
                state.batch,
                indonesian,
            ) {
                Ok(links) => {
                    app.link_builder.note = match copy_to_clipboard(&links.join("\n")) {
                        Ok(()) => tr(
                            indonesian,
                            "Links copied to the clipboard.",
                            "Tautan disalin ke clipboard.",
                        ),
                        Err(error) => error,
                    };
                }
                Err(error) => app.link_builder.note = error,
            }
            refresh_preview(window, &mut app);
        }
        "composer-lb-add" => {
            let Ok(mut app) = app_arc.lock() else {
                return true;
            };
            pull_embedded_link_builder(window, &mut app);
            let indonesian = window.get_indonesian();
            let state = &app.link_builder;
            match crate::pages::link_builder::build_links(
                &state.site_key,
                &state.mode_key,
                &state.fields,
                &state.batch_text,
                state.batch,
                indonesian,
            ) {
                Ok(links) => {
                    let props = global(window);
                    let existing: Vec<String> = props
                        .get_urls_text()
                        .lines()
                        .map(str::trim)
                        .filter(|line| !line.is_empty())
                        .map(str::to_owned)
                        .collect();
                    let additions: Vec<String> = links
                        .iter()
                        .filter(|url| !existing.contains(url))
                        .cloned()
                        .collect();
                    let count = additions.len();
                    let mut merged = existing;
                    merged.extend(additions);
                    props.set_urls_text(merged.join("\n").into());
                    app.link_builder.note = tr(
                        indonesian,
                        &format!(
                            "Added {count} new link(s) to the download list. Existing links were skipped. Choose your download settings, then add the jobs to the queue."
                        ),
                        &format!(
                            "{count} tautan baru ditambahkan ke daftar unduhan. Tautan yang sudah ada dilewati. Atur unduhan, lalu tambahkan job ke antrean."
                        ),
                    );
                }
                Err(error) => app.link_builder.note = error,
            }
            refresh_preview(window, &mut app);
        }
        "composer-lb-configure" => {
            let Ok(mut app) = app_arc.lock() else {
                return true;
            };
            pull_embedded_link_builder(window, &mut app);
            let indonesian = window.get_indonesian();
            crate::pages::link_builder::sync_state(&mut app.link_builder, indonesian);
            let site = app.link_builder.detected_site.clone();
            if !site.is_empty() {
                open_studio_for(window, &mut app, Some(&site));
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
        "composer-studio-tab-reference" => {
            let Ok(mut app) = app_arc.lock() else {
                return true;
            };
            reload_reference(window, &mut app, false);
        }
        "composer-studio-tab-value" | "composer-studio-value-key" => {
            if let Ok(mut app) = app_arc.lock() {
                init_config_value_editor(window, &mut app);
            }
        }
        "composer-start-oauth" => {
            start_oauth(window, app_arc);
        }
        "composer-stop-oauth" => {
            if let Ok(mut app) = app_arc.lock() {
                stop_oauth_process(&mut app);
                sync_oauth_props(window, &app);
            }
        }
        "composer-send-oauth" => {
            send_oauth_response(window, app_arc);
        }
        "composer-copy-oauth" => {
            copy_oauth_command(window, app_arc);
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
        "implemented in the job card (shared LinkBuilderState; add/copy/export/import/configure; guided links merged by ensure_urls path)",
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
        "implemented: real child process (start/stop/send), streamed redacted output, pixiv stdin code, gdl_logic localhost callback GET off the GUI thread",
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
        "implemented: generated per-option forms for every catalog key (goal filtering + pending apply), editor tabs (postprocessors, path rules, content filter, structured values), full reference tab (documented paths, targets, pending drafts), per-site archive tab, typed advanced tab, review/discard tab; postprocessor More options opens the full postprocessor catalog in the reference tab",
    ),
    (
        "add_to_queue (+ save-defaults-first prompt)",
        "implemented (confirm dialog)",
    ),
    (
        "copy_commands",
        "implemented via arboard OS clipboard (message dialog only confirms, Python parity)",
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
            path_overrides: Vec::new(),
            path_removals: Vec::new(),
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
    fn config_mode_tab_indices_follow_the_shifted_strip() {
        assert_eq!(logical_tab_index(false, TAB_AUTH), TAB_AUTH);
        assert_eq!(logical_tab_index(false, TAB_DOWNLOAD), TAB_DOWNLOAD);
        // Config mode prepends "Start here".
        assert_eq!(logical_tab_index(true, TAB_DOWNLOAD), TAB_DOWNLOAD + 1);
        assert_eq!(logical_tab_index(true, TAB_AUTH), TAB_AUTH + 1);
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
    fn save_as_uses_the_same_worker_cookie_and_plaintext_credential_guards() {
        let mut vm = sample_vm();
        assert!(config_save_guard(&vm, 1, false).is_some());
        vm.state.secret_value = "hunter2".to_owned();
        vm.state.auth_category = "pixiv".to_owned();
        vm.state.secret_key = "password".to_owned();
        assert!(config_save_guard(&vm, 0, false).is_some());
        vm.credential_ack = true;
        assert_eq!(config_save_guard(&vm, 0, false), None);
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
                .any(|(_, status)| status.contains("implemented"))
        );
    }

    fn test_spec(key: &str, value_type: &str, scope: &str) -> ConfigOptionSpec {
        ConfigOptionSpec {
            key: key.to_owned(),
            value_type: value_type.to_owned(),
            default: Value::Null,
            group: "Test".to_owned(),
            description: format!("{key} description"),
            choices: Vec::new(),
            sensitive: false,
            scope: scope.to_owned(),
            allowed_types: Vec::new(),
            string_items: false,
            example: String::new(),
            choice_help: BTreeMap::new(),
            suggestions: Vec::new(),
        }
    }

    #[test]
    fn goal_filter_covers_paths_history_network_and_search() {
        let specs = vec![
            test_spec("base-directory", "text", "general"),
            test_spec("directory", "json", "general"),
            test_spec("filename", "json", "general"),
            test_spec("archive", "text", "general"),
            test_spec("retries", "integer", "general"),
            test_spec("ugoira", "boolean", "site"),
            test_spec("comments", "boolean", "site"),
        ];
        let (paths, hidden) = goal_visible_specs(&specs, 2, "", false, false);
        assert_eq!(
            paths
                .iter()
                .map(|spec| spec.key.as_str())
                .collect::<Vec<_>>(),
            ["base-directory"]
        );
        assert!(hidden >= 2);
        let (history, _) = goal_visible_specs(&specs, 3, "", false, false);
        assert_eq!(history[0].key, "archive");
        let (network, _) = goal_visible_specs(&specs, 4, "", false, false);
        assert_eq!(network[0].key, "retries");
        let (searched, _) = goal_visible_specs(&specs, 0, "ugoira", false, false);
        assert_eq!(searched.len(), 1);
        assert_eq!(searched[0].key, "ugoira");
        let (all, _) = goal_visible_specs(&specs, 2, "", true, false);
        assert_eq!(all.len(), specs.len());
        let (starter, _) = goal_visible_specs(&specs, 0, "", false, false);
        assert!(starter.iter().any(|spec| spec.key == "ugoira"));
        assert!(starter.iter().any(|spec| spec.key == "base-directory"));
    }

    #[test]
    fn site_form_specs_merge_existing_keys_and_current_sources() {
        let proposed = json!({
            "extractor": {
                "quality": "high",
                "pixiv": {"ugoira": false, "my-opt": 1, "Bad Key": 2}
            }
        });
        let specs = site_form_specs("pixiv", &proposed, false);
        let custom = specs
            .iter()
            .find(|spec| spec.key == "my-opt")
            .expect("custom key kept");
        assert_eq!(custom.group, "From your config");
        assert!(!specs.iter().any(|spec| spec.key == "Bad Key"));
        let ugoira = specs
            .iter()
            .find(|spec| spec.key == "ugoira")
            .expect("ugoira spec");
        let (value, source, explicit) = current_config_value("pixiv", ugoira, &proposed);
        assert_eq!(value, json!(false));
        assert_eq!(source, ConfigValueSource::SiteOverride);
        assert!(explicit);
        let quality = test_spec("quality", "text", "general");
        let (_, source, _) = current_config_value("pixiv", &quality, &proposed);
        assert_eq!(source, ConfigValueSource::InheritedGeneral);
        let (_, source, explicit) = current_config_value("", &quality, &proposed);
        assert_eq!(source, ConfigValueSource::General);
        assert!(explicit);
        let missing = test_spec("no-such-option", "text", "site");
        let (_, source, explicit) = current_config_value("pixiv", &missing, &proposed);
        assert_eq!(source, ConfigValueSource::BuiltInDefault);
        assert!(!explicit);
    }

    #[test]
    fn generated_control_kind_follows_python_card_branches() {
        let bool_spec = test_spec("ugoira", "boolean", "site");
        assert_eq!(
            generated_control_kind(&bool_spec, &json!(true)),
            GeneratedControl::BoolCheck
        );
        let mut choice_spec = test_spec("quality", "text", "site");
        choice_spec.choices = vec![json!("high"), json!("low")];
        assert_eq!(
            generated_control_kind(&choice_spec, &json!("high")),
            GeneratedControl::ChoiceCombo
        );
        let mut checklist_spec = test_spec("include", "json", "site");
        checklist_spec.default = json!([]);
        checklist_spec.choices = vec![json!("posts"), json!("reels")];
        assert_eq!(
            generated_control_kind(&checklist_spec, &json!([])),
            GeneratedControl::Checklist
        );
        let json_spec = test_spec("headers", "json", "general");
        assert_eq!(
            generated_control_kind(&json_spec, &json!({})),
            GeneratedControl::Structured
        );
        let mut sensitive_spec = test_spec("password", "text", "site");
        sensitive_spec.sensitive = true;
        assert_eq!(
            generated_control_kind(&sensitive_spec, &json!("x")),
            GeneratedControl::Text
        );
        let text_spec = test_spec("proxy", "text", "general");
        assert_eq!(
            generated_control_kind(&text_spec, &json!("p")),
            GeneratedControl::Text
        );
    }

    #[test]
    fn parse_generated_pending_validates_sensitive_and_typed_values() {
        let mut password = test_spec("password", "text", "site");
        password.sensitive = true;
        let retries = test_spec("retries", "integer", "general");
        let specs = vec![password, retries];
        let mut pending: BTreeMap<(String, String), GeneratedPending> = BTreeMap::new();
        pending.insert(
            ("pixiv".to_owned(), "password".to_owned()),
            GeneratedPending {
                kind: PendingKind::Raw("secret".to_owned()),
                ack: false,
            },
        );
        let error =
            parse_generated_pending(&specs, &pending, "pixiv", false).expect_err("ack required");
        assert!(error.contains("Enter Password"), "{error}");
        pending
            .get_mut(&("pixiv".to_owned(), "password".to_owned()))
            .expect("pending")
            .ack = true;
        let pairs =
            parse_generated_pending(&specs, &pending, "pixiv", false).expect("acked secret parses");
        assert_eq!(pairs, vec![("password".to_owned(), json!("secret"))]);
        pending.insert(
            ("pixiv".to_owned(), "retries".to_owned()),
            GeneratedPending {
                kind: PendingKind::Raw("abc".to_owned()),
                ack: false,
            },
        );
        let error = parse_generated_pending(&specs, &pending, "pixiv", false)
            .expect_err("integer parse fails");
        assert!(error.starts_with("Retry failed downloads:"), "{error}");
    }

    #[test]
    fn collect_prepared_urls_merges_guided_links_and_activity_gate() {
        let merged = collect_prepared_urls(
            "https://example.com/a\n",
            &[
                "https://example.com/a".to_owned(),
                "https://example.com/b".to_owned(),
            ],
            false,
        )
        .expect("merged urls");
        assert_eq!(merged, ["https://example.com/a", "https://example.com/b"]);
        let guided_only = collect_prepared_urls("", &["https://example.com/b".to_owned()], false)
            .expect("guided-only urls");
        assert_eq!(guided_only, ["https://example.com/b"]);
        assert!(collect_prepared_urls("", &[], false).is_err());
        let mut state = crate::pages::link_builder::LinkBuilderState::default();
        assert!(!guided_links_active(&state));
        state.fields[0] = "https://example.com/a".to_owned();
        assert!(guided_links_active(&state));
        state.batch = true;
        state.batch_text.clear();
        assert!(!guided_links_active(&state));
        state.batch_text = "123".to_owned();
        assert!(guided_links_active(&state));
    }

    #[test]
    fn reference_filter_help_and_postprocessor_catalog_search() {
        let options = gdl_composer::documented_config_options();
        assert!(options.len() > 100);
        let zip_rows = filter_documented_options(&options, "postprocessor.", "zip", false);
        assert!(!zip_rows.is_empty());
        assert!(
            zip_rows
                .iter()
                .all(|(raw, _, _)| raw.starts_with("postprocessor."))
        );
        let filename = options
            .iter()
            .find(|entry| entry.get("path").and_then(Value::as_str) == Some("extractor.*.filename"))
            .expect("filename entry");
        let help = reference_help_text(filename, false);
        assert!(help.contains("Default:"), "{help}");
        assert!(help.contains("Example:"), "{help}");
        assert_eq!(postprocessor_catalog_search("zip"), "postprocessor.zip.");
        assert_eq!(postprocessor_catalog_search(""), "postprocessor.");
        assert_eq!(typed_kind_index("json"), 4);
        assert_eq!(typed_kind(0), "text");
    }

    #[test]
    fn path_overrides_apply_in_proposed_config() {
        fn key_part(text: &str) -> gdl_config::ConfigPathPart {
            gdl_config::ConfigPathPart::Key(text.to_owned())
        }
        let mut vm = sample_vm();
        let path = vec![
            key_part("extractor"),
            key_part("pixiv"),
            key_part("quality"),
        ];
        vm.path_overrides = vec![(path.clone(), json!("high"))];
        let proposed = proposed_config(&vm);
        assert_eq!(proposed["extractor"]["pixiv"]["quality"], json!("high"));
        let mut overrides: Vec<(gdl_config::ConfigPath, Value)> = Vec::new();
        upsert_path_override(&mut overrides, path.clone(), json!("low"));
        upsert_path_override(&mut overrides, path.clone(), json!("high"));
        assert_eq!(overrides.len(), 1);
        remove_path_override(&mut overrides, &path);
        assert!(overrides.is_empty());
        assert!(requires_saved_config(&vm));
    }

    #[test]
    fn ref_action_name_additions_match_existing_action() {
        fn key_part(text: &str) -> gdl_config::ConfigPathPart {
            gdl_config::ConfigPathPart::Key(text.to_owned())
        }
        let proposed = json!({
            "extractor": {"pixiv": {"postprocessors": [{"name": "zip", "keep-files": true}]}}
        });
        let path = vec![
            key_part("extractor"),
            key_part("pixiv"),
            key_part("postprocessors"),
            gdl_config::ConfigPathPart::Index(0),
            key_part("compression"),
        ];
        assert!(ref_action_name_additions(&proposed, &path, "zip").is_empty());
        let additions = ref_action_name_additions(&proposed, &path, "exec");
        assert_eq!(additions.len(), 1);
        assert_eq!(additions[0].1, json!("exec"));
        assert_eq!(path_part_text(additions[0].0.last().expect("last")), "name");
    }

    #[test]
    fn oauth_send_plan_and_local_http_helpers() {
        assert_eq!(
            oauth_send_plan("pixiv", " code123 ", false),
            Ok(OAuthSend::PixivCode("code123".to_owned()))
        );
        assert_eq!(
            oauth_send_plan(
                "reddit",
                "https://mikf.github.io/gallery-dl/oauth-redirect.html?state=abc&code=xyz",
                false
            ),
            Ok(OAuthSend::Callback(
                "http://localhost:6414/?state=abc&code=xyz".to_owned()
            ))
        );
        assert!(oauth_send_plan("reddit", "https://evil.example/?state=a&code=b", false).is_err());
        assert!(oauth_send_plan("reddit", "  ", false).is_err());
        let request = build_local_http_request("http://localhost:6414/?state=abc&code=xyz")
            .expect("request text");
        assert!(
            request.starts_with("GET /?state=abc&code=xyz HTTP/1.1"),
            "{request}"
        );
        assert!(parse_http_status_line("HTTP/1.1 200 OK").is_ok());
        assert!(parse_http_status_line("HTTP/1.1 500 Server Error").is_err());
        assert!(parse_http_status_line("garbage").is_err());
        assert!(
            gdl_logic::oauth_flow_guidance("reddit")
                .expect("guidance")
                .contains("localhost:6414")
        );
        assert!(
            gdl_logic::oauth_flow_guidance("pixiv")
                .expect("pixiv guidance")
                .contains("30 seconds")
        );
    }

    #[test]
    fn advanced_key_validation_and_archive_pairs() {
        assert!(valid_advanced_key("my-opt_1.x"));
        assert!(!valid_advanced_key("1bad"));
        assert!(!valid_advanced_key("bad key"));
        assert!(!valid_advanced_key(""));
        let pairs =
            archive_draft_pairs("D:/a.sqlite3", false, "{service}\\_x").expect("archive block");
        assert!(pairs.contains(&("archive".to_owned(), json!("D:/a.sqlite3"))));
        assert!(pairs.contains(&("duplicates".to_owned(), json!(false))));
        assert!(pairs.contains(&("archive-format".to_owned(), json!("{service}_x"))));
        assert!(archive_draft_pairs("", false, "").is_err());
    }
}
