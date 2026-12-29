//! GUI-facing management helpers; persistence and policy live in `gdl_manage`
//! and `gdl_store`, with blocking operations kept out of Slint callbacks.

use std::path::{Path, PathBuf};

use gdl_manage::accounts::{
    self, AccountEditorState, ActivateProfileOutcome, DeleteProfileOutcome, ForgetSecretOutcome,
    ProfileForm, SaveProfileOutcome,
};
use gdl_store::FeatureStore;
use serde_json::Value;

use crate::app::ManageRow;

fn now_seconds() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

/// Next run timestamp for the schedule form.  Uses the shared local-time
/// logic (`gdl_logic::next_schedule_time`) like the scheduler itself;
/// computing it on a UTC day boundary made the first run drift by the
/// timezone offset.
fn next_run_for(state: &ManageState) -> f64 {
    let schedule = serde_json::json!({
        "frequency": state.schedule_mode,
        "interval_minutes": state.schedule_interval,
        "time_of_day": if state.schedule_mode == "weekly" {
            state.schedule_weekly_time.clone()
        } else {
            state.schedule_daily.clone()
        },
        "weekdays": state.schedule_weekly,
    });
    gdl_logic::next_schedule_time(&schedule, None)
}

#[derive(Clone, Debug, Default)]
pub struct ManageState {
    pub active_tab: i32,
    pub accounts: Vec<Value>,
    pub selected_account: i32,
    pub account_editor: AccountEditorState,
    pub account_form: ProfileForm,
    pub account_status: String,
    pub schedules: Vec<Value>,
    pub selected_schedule: i32,
    pub schedule_name: String,
    pub schedule_command: String,
    pub schedule_mode: String,
    pub schedule_interval: i32,
    pub schedule_daily: String,
    pub schedule_weekly: String,
    pub schedule_weekly_time: String,
    pub schedule_enabled: bool,
    pub schedule_status: String,
    /// Account profile chosen for the schedule form ("No account profile"
    /// when none); the id is what the store saves with the schedule.
    pub schedule_account: String,
    pub schedule_account_profile_id: Option<i64>,
    pub library: Vec<Value>,
    pub selected_library: i32,
    pub library_search: String,
    pub library_status: String,
    pub history: Vec<Value>,
    pub history_status: String,
    /// gallery-dl module version probed on a worker thread at startup
    /// (`gallery-dl --version`); `None` until the probe lands (the
    /// Application tab then shows Python's "unavailable" wording).
    pub module_version: Option<String>,
}

impl ManageState {
    pub fn new() -> Self {
        let mut state = Self {
            // Python scheduler form defaults: QTimeEdit(02:00) and the
            // weekday list "0,1,2,3,4,5,6" (Monday=0).
            schedule_name: "Daily archive check".to_owned(),
            schedule_mode: "interval".to_owned(),
            schedule_interval: 60,
            schedule_daily: "02:00".to_owned(),
            schedule_weekly: "0,1,2,3,4,5,6".to_owned(),
            schedule_weekly_time: "02:00".to_owned(),
            schedule_enabled: true,
            ..Self::default()
        };
        // Python `clear_form()` selects the pixiv preset at build time.
        state.account_form.site = "pixiv".to_owned();
        state
    }
}

/// Manage-dialog tab headings in the Python order (`open_management_center`
/// in management.py): Application and Files, Library, Schedules, Clipboard
/// URLs, Accounts / Login.  (Job history lives on the main HISTORY tab.)
pub fn management_tabs(indonesian: bool) -> [&'static str; 5] {
    if indonesian {
        [
            "Aplikasi dan File",
            "Library",
            "Jadwal",
            "URL Clipboard",
            "Akun / Login",
        ]
    } else {
        [
            "Application and Files",
            "Library",
            "Schedules",
            "Clipboard URLs",
            "Accounts / Login",
        ]
    }
}

/// Validate a profile's extractor category using the shared management policy.
pub fn validate_account_site(site: &str, catalog: &[String]) -> String {
    gdl_manage::account_site_error(site, catalog)
}

/// Extractor category keys (the combo's item data in Python).
pub fn account_site_keys() -> Vec<String> {
    let mut sites = gdl_manage::installed_extractor_categories(None);
    sites.sort();
    sites.dedup();
    if !sites.iter().any(|s| s == "pixiv") {
        sites.insert(0, "pixiv".to_owned());
    }
    sites
}

/// Friendly display names from `gallery_dl_site_preset_definitions`
/// (system_tools.py); categories without a preset show their raw key.
fn site_friendly_name(key: &str) -> Option<&'static str> {
    Some(match key {
        "pixiv" => "Pixiv",
        "fanbox" => "Pixiv Fanbox",
        "kemono" => "Kemono",
        "coomer" => "Coomer",
        "patreon" => "Patreon",
        "gumroad" => "Gumroad",
        "fantia" => "Fantia",
        "ci-en" => "Ci-en",
        "flickr" => "Flickr",
        "500px" => "500px",
        "deviantart" => "DeviantArt",
        "artstation" => "ArtStation",
        "behance" => "Behance",
        "newgrounds" => "Newgrounds",
        "nijie" => "Nijie",
        "twitter" => "Twitter / X",
        "instagram" => "Instagram",
        "reddit" => "Reddit",
        "tumblr" => "Tumblr",
        "bluesky" => "Bluesky",
        "mastodon" => "Mastodon",
        "discord" => "Discord",
        "danbooru" => "Danbooru",
        "gelbooru" => "Gelbooru",
        "yandere" => "Yande.re",
        "konachan" => "Konachan",
        "safebooru" => "Safebooru",
        "rule34" => "Rule34",
        "e621" => "E621",
        "sankaku" => "Sankaku",
        "zerochan" => "Zerochan",
        "mangadex" => "MangaDex",
        "nhentai" => "Nhentai",
        "webtoons" => "Webtoons",
        "bunkr" => "Bunkr",
        "cyberdrop" => "Cyberdrop",
        "imgur" => "Imgur",
        "postimages" => "Postimages",
        "hypnohub" => "HypnoHub",
        "paheal" => "Rule34 Paheal",
        "rule34us" => "Rule34.us",
        "rule34xyz" => "Rule34.xyz",
        "rule34vault" => "R34 Vault",
        "realbooru" => "Realbooru",
        "scatbooru" => "Scatbooru",
        "sizebooru" => "SizeBooru",
        "twibooru" => "Twibooru",
        "tbib" => "The Big ImageBoard",
        "xbooru" => "XBooru",
        "atfbooru" => "ATFBooru",
        "aibooru" => "AIBooru",
        "booruvar" => "Booruvar",
        "e926" => "E926",
        "e6ai" => "E6AI",
        "derpibooru" => "Derpibooru",
        "ponybooru" => "Ponybooru",
        "furbooru" => "Furbooru",
        "rule34hentai" => "Rule34Hentai",
        "yiffverse" => "Yiff Verse",
        _ => return None,
    })
}

/// Combo display label for a category key: `Friendly (key)` when the
/// preset table has a friendly name, else the raw key (management.py
/// `site.addItem(f"{friendly} ({category})" ...)`.
pub fn account_site_label(key: &str) -> String {
    match site_friendly_name(key) {
        Some(friendly) => format!("{friendly} ({key})"),
        None => key.to_owned(),
    }
}

/// Combo display labels for the account-site combo box.
pub fn account_site_model() -> Vec<String> {
    account_site_keys()
        .iter()
        .map(|key| account_site_label(key))
        .collect()
}

/// Inverse of `account_site_label`: extract the category key from a
/// combo label (`Pixiv (pixiv)` -> `pixiv`); bare keys pass through.
pub fn account_site_key_from_label(label: &str) -> String {
    let label = label.trim();
    if let Some(open) = label.rfind(" (")
        && let Some(key) = label.strip_suffix(')')
    {
        let key = &key[open + 2..];
        if !key.is_empty() && !key.contains('(') {
            return key.trim().to_lowercase();
        }
    }
    label.to_lowercase()
}

pub fn auth_label_to_kind(label: &str) -> String {
    match label {
        "cookies.txt" => "cookies_file",
        "Username + password" => "username_password",
        "API key / token" => "api_key",
        "OAuth — connect in browser" | "OAuth" => "oauth",
        _ => "browser",
    }
    .to_owned()
}

pub fn auth_kind_to_label(kind: &str) -> String {
    match kind {
        "cookies_file" => "cookies.txt",
        "username_password" => "Username + password",
        "api_key" => "API key / token",
        "oauth" => "OAuth — connect in browser",
        _ => "Browser cookies",
    }
    .to_owned()
}

/// Find an executable by bare name on a PATH-style variable value
/// (`shutil.which` equivalent, kept pure for testing).
pub fn find_on_path(name: &str, path_var: &str) -> Option<String> {
    if name.is_empty() {
        return None;
    }
    let separator = if cfg!(windows) { ';' } else { ':' };
    let candidates: Vec<String> = if cfg!(windows) {
        let mut tried = vec![name.to_owned()];
        for ext in [".exe", ".cmd", ".bat"] {
            if !name.to_ascii_lowercase().ends_with(ext) {
                tried.push(format!("{name}{ext}"));
            }
        }
        tried
    } else {
        vec![name.to_owned()]
    };
    for dir in path_var.split(separator) {
        let dir = dir.trim();
        if dir.is_empty() {
            continue;
        }
        for candidate in &candidates {
            let path = Path::new(dir).join(candidate);
            if path.is_file() {
                return Some(path.display().to_string());
            }
        }
    }
    None
}

/// Whether a download command resolves to an existing executable
/// (mirrors `command_executable_available` in the Python core).
pub fn command_available(command: &str, path_var: &str) -> bool {
    // The stored command may carry arguments (the Rust engine mode is
    // "<exe> --gallery-dl"); availability is decided by the executable
    // token, like Python's shlex-based check.
    let command = command.trim();
    let exe = if let Some(rest) = command.strip_prefix('"') {
        rest.split('"').next().unwrap_or_default()
    } else {
        command.split_whitespace().next().unwrap_or_default()
    };
    if exe.is_empty() {
        return false;
    }
    if exe.contains('/') || exe.contains('\\') {
        Path::new(exe).is_file()
    } else {
        find_on_path(exe, path_var).is_some()
    }
}

/// Lexically resolve `path` against `cwd` (no filesystem access):
/// relative paths are anchored at `cwd`, `.`/`..` segments folded.
pub fn resolve_lexical_path(path: &str, cwd: &Path) -> String {
    let raw = path.trim();
    let parsed = Path::new(raw);
    let mut out: PathBuf = if parsed.is_absolute() {
        // Rebuild the anchor (drive prefix + root) from the leading
        // components, then fold the remaining segments below.
        let mut anchor = PathBuf::new();
        for component in parsed.components() {
            use std::path::Component::{Normal, Prefix, RootDir};
            match component {
                Prefix(prefix) => anchor.push(prefix.as_os_str()),
                RootDir => anchor.push(std::path::MAIN_SEPARATOR.to_string()),
                Normal(_) => break,
                _ => {}
            }
        }
        if anchor.as_os_str().is_empty() {
            cwd.to_path_buf()
        } else {
            anchor
        }
    } else {
        cwd.to_path_buf()
    };
    for component in parsed.components() {
        use std::path::Component::{CurDir, Normal, ParentDir};
        match component {
            CurDir => {}
            ParentDir => {
                out.pop();
            }
            Normal(part) => out.push(part),
            _ => {}
        }
    }
    if out.as_os_str().is_empty() {
        out = cwd.to_path_buf();
    }
    out.display().to_string()
}

/// The `applicationStatus` label of the Python Application tab
/// (application_tools.build_application_tools), source-run wording.
/// `module_version` is the probed gallery-dl version (`""` = unavailable,
/// Python's `ImportError` fallback wording).
pub fn application_status_text(
    version: &str,
    module_version: &str,
    download_available: bool,
    ffmpeg_found: bool,
    indonesian: bool,
) -> String {
    let module_version = if module_version.trim().is_empty() {
        if indonesian {
            "tidak tersedia"
        } else {
            "unavailable"
        }
    } else {
        module_version.trim()
    };
    if indonesian {
        format!(
            "GdlScrape {version}\nModul gallery-dl yang dipakai GUI: {module_version}\nProgram unduhan: {}\nFFmpeg di PATH: {}",
            if download_available {
                "tersedia"
            } else {
                "tidak ditemukan — periksa file hasil ekstraksi"
            },
            if ffmpeg_found {
                "ditemukan"
            } else {
                "tidak ditemukan; diperlukan untuk konversi media"
            }
        )
    } else {
        format!(
            "GdlScrape {version}\nGallery-dl module used by the GUI: {module_version}\nDownload command: {}\nFFmpeg on PATH: {}",
            if download_available {
                "available"
            } else {
                "missing — check the extracted application files"
            },
            if ffmpeg_found {
                "found"
            } else {
                "not found; needed only for media conversion"
            }
        )
    }
}

/// Parse `gallery-dl --version` stdout (`1.32.14`, optionally prefixed
/// with the program name) into the bare version string.
pub fn parse_module_version(output: &str) -> Option<String> {
    let line = output
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())?;
    let candidate = line
        .split_whitespace()
        .last()
        .unwrap_or(line)
        .trim()
        .trim_start_matches('v');
    if candidate.is_empty() || !candidate.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(candidate.to_owned())
}

/// Probe the installed gallery-dl version by running `--version` as an
/// argument list (no shell).  Blocking: call it from a worker thread
/// only.  The configured command wins when it names an external
/// gallery-dl executable; the bundled engine form (`<exe> --gallery-dl`,
/// whose subprocess cannot re-launch the running binary) falls back to
/// the `gallery-dl` executable on PATH, mirroring Python's in-process
/// `gallery_dl.version` import from the same installation.
pub fn probe_module_version(command: &str) -> Option<String> {
    let argv = gdl_core::command_string_to_argv(Some(command));
    let path_var = std::env::var("PATH").unwrap_or_default();
    let external = find_on_path("gallery-dl", &path_var);
    let executable = match argv.first() {
        Some(first) if first.to_ascii_lowercase().contains("gallery") => first.clone(),
        _ => external?,
    };
    // Bounded probe: a wrong/hanging executable must not block this worker
    // thread forever.
    let result = gdl_worker::CommandProbeWorker::new(
        format!("{} --version", gdl_core::quote_arg_for_preview(&executable)),
        Vec::new(),
        std::time::Duration::from_secs(12),
    )
    .run();
    if result.return_code != 0 {
        return None;
    }
    parse_module_version(&result.output)
}

/// The `applicationLocations` label of the Python Application tab.
/// `config` is the already-resolved display path when a config is
/// selected; `config_exists` appends the "(file exists)" / "(not created
/// yet)" state exactly like Python.
pub fn application_locations_text(
    command: Option<&str>,
    config: Option<&str>,
    config_exists: bool,
    output_resolved: &str,
    app_dir: &str,
    ffmpeg: Option<&str>,
    indonesian: bool,
) -> String {
    let command = command.filter(|value| !value.is_empty());
    let ffmpeg = ffmpeg.filter(|value| !value.is_empty());
    let text = if indonesian {
        let config_text = match config {
            Some(path) => format!(
                "{path}{}",
                if config_exists {
                    " (file tersedia)"
                } else {
                    " (belum dibuat)"
                }
            ),
            None => "Belum dipilih; buat/impor lewat Config Maker".to_owned(),
        };
        format!(
            "Program unduhan: {}\nConfig: {config_text}\nFolder unduhan bersama: {output_resolved}\nData aplikasi: {app_dir}\nFFmpeg: {}",
            command.unwrap_or("tidak ditemukan"),
            ffmpeg.unwrap_or("—"),
        )
    } else {
        let config_text = match config {
            Some(path) => format!(
                "{path}{}",
                if config_exists {
                    " (file exists)"
                } else {
                    " (not created yet)"
                }
            ),
            None => "Not selected; create/import through Config Maker".to_owned(),
        };
        format!(
            "Download program: {}\nConfig: {config_text}\nShared download folder: {output_resolved}\nApplication data: {app_dir}\nFFmpeg: {}",
            command.unwrap_or("not found"),
            ffmpeg.unwrap_or("—"),
        )
    };
    gdl_core::redact_sensitive_text(&text)
}

pub fn refresh_accounts(state: &mut ManageState, store: &FeatureStore) {
    let selected = record_id_at(&state.accounts, state.selected_account);
    match store.list_accounts() {
        Ok(rows) => {
            state.selected_account = selection_index(&rows, selected);
            state.accounts = rows;
            if selected.is_some() && state.selected_account == -1 {
                new_account(state);
                state.account_status = "The selected profile no longer exists.".to_owned();
            }
        }
        Err(error) => state.account_status = gdl_core::redact_sensitive_text(&error.to_string()),
    }
}

/// Rows of the Accounts table, one field per header column
/// (ID, Active, Profile, Site, Login method, Account / source).
/// The sixth header column is the stretch column, so its text goes in
/// `c6` and `c5` stays empty (the Slint row renders `c5` at zero width).
pub fn account_rows(state: &ManageState, active_id: Option<i64>) -> Vec<ManageRow> {
    state
        .accounts
        .iter()
        .map(|row| {
            let r = accounts::account_row(row, active_id);
            ManageRow {
                c0: format!("#{}", r.id).into(),
                c1: if r.active { "Yes" } else { "" }.into(),
                c2: r.name.into(),
                c3: r.site.into(),
                c4: r.method.into(),
                c5: "".into(),
                c6: r.detail.into(),
            }
        })
        .collect()
}

pub fn select_account(state: &mut ManageState, index: i32) {
    state.selected_account = index;
    let Some(record) = state.accounts.get(index as usize).cloned() else {
        return;
    };
    accounts::load_profile(&record, &mut state.account_editor, &mut state.account_form);
}

pub fn new_account(state: &mut ManageState) {
    state.selected_account = -1;
    state.account_editor = AccountEditorState::default();
    state.account_form = ProfileForm::default();
    state.account_form.site = "pixiv".to_owned();
    state.account_form.browser = "chrome".to_owned();
    state.account_status = String::new();
}

/// Raw account-form field texts pulled from the Slint window.
pub struct AccountFormValues<'a> {
    pub name: &'a str,
    pub site: &'a str,
    pub auth: &'a str,
    pub username: &'a str,
    pub password: &'a str,
    pub browser: &'a str,
    pub browser_profile: &'a str,
    pub browser_domain: &'a str,
    pub cookie_file: &'a str,
    pub secret_key: &'a str,
    pub oauth_instance: &'a str,
    pub cache_path: &'a str,
}

pub fn pull_account_form(state: &mut ManageState, values: &AccountFormValues<'_>) {
    state.account_form.name = values.name.to_owned();
    state.account_form.site = account_site_key_from_label(values.site);
    state.account_form.auth_kind = auth_label_to_kind(values.auth);
    state.account_form.username = values.username.to_owned();
    state.account_form.api_username = values.username.to_owned();
    state.account_form.password = values.password.to_owned();
    state.account_form.api_secret = values.password.to_owned();
    state.account_form.browser = values.browser.to_owned();
    state.account_form.browser_profile = values.browser_profile.to_owned();
    state.account_form.browser_domain = values.browser_domain.to_owned();
    state.account_form.cookie_file = values.cookie_file.to_owned();
    state.account_form.secret_key = values.secret_key.to_owned();
    state.account_form.oauth_instance = values.oauth_instance.to_owned();
    state.account_form.cache_file = values.cache_path.to_owned();
}

pub fn save_account(
    state: &mut ManageState,
    store: &FeatureStore,
    vault: &gdl_store::SecretVault,
    confirm: &mut dyn FnMut(&str, &str) -> bool,
) {
    let catalog = account_site_keys();
    let cache_dir = gdl_manage::paths::account_cache_dir()
        .unwrap_or_else(|_| std::env::temp_dir().join("gdl_accounts"));
    match accounts::save_profile(
        store,
        vault,
        &mut state.account_editor,
        &mut state.account_form,
        &catalog,
        &cache_dir,
        confirm,
    ) {
        SaveProfileOutcome::Saved {
            account_id,
            profile_name,
            warnings,
            ..
        } => {
            state.account_status = format!("Saved profile #{account_id}: {profile_name}");
            if let Some(w) = warnings.first() {
                state.account_status.push_str(&format!(" ({})", w.message));
            }
            state.account_form.password.clear();
            state.account_form.api_secret.clear();
            refresh_accounts(state, store);
            if let Some(pos) = state
                .accounts
                .iter()
                .position(|r| r.get("id").and_then(Value::as_i64) == Some(account_id))
            {
                state.selected_account = pos as i32;
            }
        }
        SaveProfileOutcome::Rejected(msg) => {
            state.account_status = format!("{}: {}", msg.title, msg.message);
        }
        SaveProfileOutcome::Cancelled => {
            state.account_status = "Cancelled.".to_owned();
        }
    }
}

pub fn activate_account(
    state: &mut ManageState,
    store: &FeatureStore,
    vault: &gdl_store::SecretVault,
) -> Option<i64> {
    match accounts::activate_profile(store, vault, &state.account_editor) {
        ActivateProfileOutcome::Activated { account_id } => {
            state.account_status = format!("Active profile: #{account_id}");
            Some(account_id)
        }
        ActivateProfileOutcome::Warning(msg) => {
            state.account_status = format!("{}: {}", msg.title, msg.message);
            None
        }
        ActivateProfileOutcome::Ignored => {
            state.account_status = "No account selected.".to_owned();
            None
        }
    }
}

pub fn forget_account_secret(
    state: &mut ManageState,
    store: &FeatureStore,
    vault: &gdl_store::SecretVault,
    confirm: &mut dyn FnMut(&str, &str) -> bool,
) {
    match accounts::forget_secret(
        store,
        vault,
        &mut state.account_editor,
        &mut state.account_form,
        confirm,
    ) {
        ForgetSecretOutcome::Removed => {
            state.account_status = "Stored password/token was removed.".to_owned()
        }
        ForgetSecretOutcome::Information(msg) | ForgetSecretOutcome::Warning(msg) => {
            state.account_status = format!("{}: {}", msg.title, msg.message)
        }
        ForgetSecretOutcome::Ignored => state.account_status = "Cancelled.".to_owned(),
    }
}

pub fn delete_account(
    state: &mut ManageState,
    store: &FeatureStore,
    vault: &gdl_store::SecretVault,
    active_id: &mut Option<i64>,
    confirm: &mut dyn FnMut(&str, &str) -> bool,
) {
    let cache_dir = gdl_manage::paths::account_cache_dir()
        .unwrap_or_else(|_| std::env::temp_dir().join("gdl_accounts"));
    match accounts::delete_profile(
        store,
        vault,
        &mut state.account_editor,
        &mut state.account_form,
        active_id,
        &cache_dir,
        confirm,
    ) {
        DeleteProfileOutcome::Deleted { warnings, .. } => {
            state.account_status = "Profile deleted.".to_owned();
            if let Some(w) = warnings.first() {
                state.account_status.push_str(&format!(" {}", w.message));
            }
            refresh_accounts(state, store);
            state.selected_account = -1;
        }
        DeleteProfileOutcome::Warning(msg) => {
            state.account_status = format!("{}: {}", msg.title, msg.message)
        }
        DeleteProfileOutcome::Ignored => {
            state.account_status = "No profile selected / cancelled.".to_owned()
        }
    }
}

pub fn refresh_schedules(state: &mut ManageState, store: &FeatureStore) {
    let selected = state.selected_schedule_index_id();
    match store.list_schedules() {
        Ok(rows) => {
            state.selected_schedule = selection_index(&rows, selected);
            state.schedules = rows;
            if selected.is_some() && state.selected_schedule == -1 {
                new_schedule(state);
                state.schedule_status = "The selected schedule no longer exists.".to_owned();
            }
        }
        Err(error) => state.schedule_status = gdl_core::redact_sensitive_text(&error.to_string()),
    }
}

/// Rows of the Schedules table, one field per header column
/// (ID, Enabled, Name, Frequency, Next run, Account, Commands).
pub fn schedule_rows(state: &ManageState) -> Vec<ManageRow> {
    state
        .schedules
        .iter()
        .map(|row| {
            let id = row.get("id").and_then(Value::as_i64).unwrap_or_default();
            let enabled = row.get("enabled").and_then(Value::as_i64).unwrap_or(0) != 0;
            let name = row.get("name").and_then(Value::as_str).unwrap_or("");
            let mode = row.get("frequency").and_then(Value::as_str).unwrap_or("");
            let next = row
                .get("next_run_at")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let next_text = gdl_manage::format_schedule_timestamp(&Value::from(next));
            let account = row
                .get("account_profile_id")
                .and_then(Value::as_i64)
                .map(|id| {
                    state
                        .accounts
                        .iter()
                        .find(|account| account.get("id").and_then(Value::as_i64) == Some(id))
                        .and_then(|account| account.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or("Missing profile")
                        .to_owned()
                })
                .unwrap_or_default();
            let commands = row
                .get("command_text")
                .and_then(Value::as_str)
                .map(|text| text.lines().count())
                .unwrap_or(0);
            ManageRow {
                c0: format!("#{id}").into(),
                c1: (if enabled { "on" } else { "off" }).into(),
                c2: name.into(),
                c3: mode.into(),
                c4: next_text.into(),
                c5: account.into(),
                c6: commands.to_string().into(),
            }
        })
        .collect()
}

fn schedule_account_entry_label(row: &Value) -> String {
    let id = row.get("id").and_then(Value::as_i64).unwrap_or(0);
    let name = row.get("name").and_then(Value::as_str).unwrap_or("");
    let site = row.get("site").and_then(Value::as_str).unwrap_or("");
    format!("#{id} {name} ({site})")
}

/// Combo items for the schedule's account profile: the "none" entry plus
/// every saved account, in the same format as the account table rows.
pub fn schedule_account_model(state: &ManageState) -> Vec<String> {
    let mut items = vec!["No account profile".to_owned()];
    items.extend(state.accounts.iter().map(schedule_account_entry_label));
    items
}

pub fn schedule_account_label(state: &ManageState, id: Option<i64>) -> String {
    id.and_then(|id| {
        state
            .accounts
            .iter()
            .find(|row| row.get("id").and_then(Value::as_i64) == Some(id))
            .map(schedule_account_entry_label)
    })
    .unwrap_or_else(|| "No account profile".to_owned())
}

pub fn schedule_account_id_from_label(state: &ManageState, label: &str) -> Option<i64> {
    let index = schedule_account_model(state)
        .iter()
        .position(|item| item == label)?;
    index
        .checked_sub(1)
        .and_then(|row| state.accounts.get(row))
        .and_then(|row| row.get("id").and_then(Value::as_i64))
}

pub fn select_schedule(state: &mut ManageState, index: i32) {
    state.selected_schedule = index;
    let Some(row) = state.schedules.get(index as usize) else {
        return;
    };
    state.schedule_name = row
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    state.schedule_command = row
        .get("command_text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let form = gdl_manage::ScheduleForm::from_record(row);
    state.schedule_mode = form.frequency;
    state.schedule_interval = form.interval_minutes.clamp(1, i32::MAX as i64) as i32;
    state.schedule_daily = form.time_of_day.clone();
    state.schedule_weekly = form.weekdays;
    state.schedule_weekly_time = form.time_of_day;
    state.schedule_enabled = row.get("enabled").and_then(Value::as_i64).unwrap_or(0) != 0;
    let profile_id = row.get("account_profile_id").and_then(Value::as_i64);
    let account_label = schedule_account_label(state, profile_id);
    state.schedule_account_profile_id = profile_id;
    state.schedule_account = account_label;
}

pub fn new_schedule(state: &mut ManageState) {
    state.selected_schedule = -1;
    state.schedule_name = "Daily archive check".to_owned();
    state.schedule_command.clear();
    state.schedule_mode = "interval".to_owned();
    state.schedule_interval = 60;
    state.schedule_daily = "02:00".to_owned();
    state.schedule_weekly = "0,1,2,3,4,5,6".to_owned();
    state.schedule_weekly_time = "02:00".to_owned();
    state.schedule_enabled = true;
    state.schedule_account = "No account profile".to_owned();
    state.schedule_account_profile_id = None;
    state.schedule_status = String::new();
}

pub fn save_schedule(
    state: &mut ManageState,
    store: &FeatureStore,
    confirm: &mut dyn FnMut(&str, &str) -> bool,
) {
    let command = match gdl_manage::prepare_schedule_commands(&state.schedule_command) {
        Ok(command) => command,
        Err(error) => {
            state.schedule_status = error;
            return;
        }
    };
    let credentials_removed = command.safe != command.raw;
    if credentials_removed {
        // Storing inline credentials is never allowed: ask before replacing
        // them, exactly like Python's save(), and save disabled.
        let accepted = confirm(
            "Schedule credentials removed",
            "Inline credentials cannot be stored in a schedule. They will be replaced \
             with a redacted placeholder and the schedule will be saved disabled. \
             Remove the inline credential, then use an Account profile, cookies, or \
             config authentication before enabling it. Save it anyway?",
        );
        if !accepted {
            state.schedule_status =
                "Schedule not saved: remove the inline credential first.".to_owned();
            return;
        }
        state.schedule_command = command.safe.clone();
        state.schedule_enabled = false;
    }
    let existing = state.selected_schedule_index_id();
    let form = gdl_manage::ScheduleForm {
        name: if state.schedule_name.trim().is_empty() {
            "Schedule".to_owned()
        } else {
            state.schedule_name.trim().to_owned()
        },
        frequency: state.schedule_mode.clone(),
        interval_minutes: i64::from(state.schedule_interval.max(1)),
        time_of_day: if state.schedule_mode == "weekly" {
            state.schedule_weekly_time.clone()
        } else {
            state.schedule_daily.clone()
        },
        weekdays: state.schedule_weekly.clone(),
        enabled: state.schedule_enabled,
        account_profile_id: state.schedule_account_profile_id,
        command_text: command.raw,
    };
    let mut values = form
        .to_values(&command.safe)
        .as_object()
        .cloned()
        .unwrap_or_default();
    // compute next_run_at
    let next = next_run_for(state);
    values.insert("next_run_at".to_owned(), Value::from(next));
    match store.save_schedule(&Value::Object(values), existing) {
        Ok(id) => {
            state.schedule_status = if credentials_removed {
                format!("Saved schedule #{id} disabled: inline credentials were replaced.")
            } else {
                format!("Saved schedule #{id}.")
            };
            refresh_schedules(state, store);
            if let Some(pos) = state
                .schedules
                .iter()
                .position(|r| r.get("id").and_then(Value::as_i64) == Some(id))
            {
                state.selected_schedule = pos as i32;
            }
        }
        Err(err) => {
            state.schedule_status = format!(
                "Schedule save failed: {}",
                gdl_core::redact_sensitive_text(&err.to_string())
            )
        }
    }
}

impl ManageState {
    pub fn selected_schedule_index_id(&self) -> Option<i64> {
        record_id_at(&self.schedules, self.selected_schedule)
    }
    pub fn selected_library_id(&self) -> Option<i64> {
        record_id_at(&self.library, self.selected_library)
    }
}

fn record_id_at(rows: &[Value], index: i32) -> Option<i64> {
    rows.get(usize::try_from(index).ok()?)?.get("id")?.as_i64()
}

fn selection_index(rows: &[Value], id: Option<i64>) -> i32 {
    id.and_then(|id| {
        rows.iter()
            .position(|row| row.get("id").and_then(Value::as_i64) == Some(id))
    })
    .and_then(|index| i32::try_from(index).ok())
    .unwrap_or(-1)
}

pub fn toggle_schedule(state: &mut ManageState, store: &FeatureStore) {
    let Some(id) = state.selected_schedule_index_id() else {
        state.schedule_status = "No schedule selected.".to_owned();
        return;
    };
    let Some(row) = state
        .schedules
        .iter()
        .find(|r| r.get("id").and_then(Value::as_i64) == Some(id))
    else {
        return;
    };
    let enabled = row.get("enabled").and_then(Value::as_i64).unwrap_or(0) != 0;
    match store.set_schedule_enabled(id, !enabled) {
        Ok(()) => {
            state.schedule_enabled = !enabled;
            state.schedule_status = format!(
                "Schedule #{id} {}.",
                if enabled { "disabled" } else { "enabled" }
            );
            refresh_schedules(state, store);
        }
        Err(err) => {
            state.schedule_status = format!(
                "Schedule update failed: {}",
                gdl_core::redact_sensitive_text(&err.to_string())
            )
        }
    }
}

pub fn delete_schedule(state: &mut ManageState, store: &FeatureStore) {
    let Some(id) = state.selected_schedule_index_id() else {
        state.schedule_status = "No schedule selected.".to_owned();
        return;
    };
    match store.delete_schedules(&[id]) {
        Ok(()) => {
            state.schedule_status = format!("Schedule #{id} deleted.");
            state.selected_schedule = -1;
            refresh_schedules(state, store);
        }
        Err(err) => {
            state.schedule_status = format!(
                "Schedule delete failed: {}",
                gdl_core::redact_sensitive_text(&err.to_string())
            )
        }
    }
}

pub fn advance_schedule(state: &mut ManageState, store: &FeatureStore) {
    let Some(schedule) = usize::try_from(state.selected_schedule)
        .ok()
        .and_then(|index| state.schedules.get(index))
    else {
        state.schedule_status = "No schedule selected.".to_owned();
        return;
    };
    let Some(id) = schedule.get("id").and_then(Value::as_i64) else {
        state.schedule_status = "No schedule selected.".to_owned();
        return;
    };
    let next = gdl_logic::next_schedule_time(schedule, None);
    match store.defer_schedule(id, next) {
        Ok(()) => {
            state.schedule_status = format!("Schedule #{id} advanced.");
            refresh_schedules(state, store);
        }
        Err(err) => {
            state.schedule_status = format!(
                "Schedule advance failed: {}",
                gdl_core::redact_sensitive_text(&err.to_string())
            )
        }
    }
}

pub fn defer_schedule(state: &mut ManageState, store: &FeatureStore) {
    let Some(id) = state.selected_schedule_index_id() else {
        state.schedule_status = "No schedule selected.".to_owned();
        return;
    };
    let next = now_seconds() + 5.0 * 60.0;
    match store.defer_schedule(id, next) {
        Ok(()) => {
            state.schedule_status = format!("Schedule #{id} deferred by 5 minutes.");
            refresh_schedules(state, store);
        }
        Err(err) => {
            state.schedule_status = format!(
                "Schedule defer failed: {}",
                gdl_core::redact_sensitive_text(&err.to_string())
            )
        }
    }
}

pub fn refresh_library(state: &mut ManageState, store: &FeatureStore) {
    let selected = state.selected_library_id();
    match store.list_library(&state.library_search) {
        Ok(rows) => {
            state.selected_library = selection_index(&rows, selected);
            state.library = rows;
        }
        Err(error) => state.library_status = gdl_core::redact_sensitive_text(&error.to_string()),
    }
}

/// Rows of the Library table, one field per header column
/// (ID, Title, Service, Tag, Last status, New files, URL).
pub fn library_rows(state: &ManageState) -> Vec<ManageRow> {
    state
        .library
        .iter()
        .map(|row| {
            let id = row.get("id").and_then(Value::as_i64).unwrap_or_default();
            let url = row.get("url").and_then(Value::as_str).unwrap_or("");
            let title = row.get("title").and_then(Value::as_str).unwrap_or("");
            let service = row.get("service").and_then(Value::as_str).unwrap_or("");
            let tag = row.get("tag").and_then(Value::as_str).unwrap_or("");
            let status = row.get("last_status").and_then(Value::as_str).unwrap_or("");
            let new_files = row
                .get("last_downloaded")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            ManageRow {
                c0: format!("#{id}").into(),
                c1: title.into(),
                c2: service.into(),
                c3: tag.into(),
                c4: status.into(),
                c5: new_files.to_string().into(),
                c6: url.into(),
            }
        })
        .collect()
}

pub fn add_library_from_queue(
    state: &mut ManageState,
    store: &FeatureStore,
    jobs: &[gdl_core::DownloadJob],
    account_profile_id: Option<i64>,
) {
    let import = gdl_manage::library_entries_from_jobs(jobs, account_profile_id);
    let redacted_count = import.redacted_count;
    match store.add_library_entries(&import.entries) {
        Ok(ids) => {
            state.library_status = format!(
                "Added {} library entr(y/ies).{}",
                ids.len(),
                if redacted_count > 0 {
                    format!(
                        " {}",
                        gdl_manage::library_credentials_warning(redacted_count)
                    )
                } else {
                    String::new()
                }
            );
            refresh_library(state, store);
        }
        Err(err) => {
            state.library_status = format!(
                "Library add failed: {}",
                gdl_core::redact_sensitive_text(&err.to_string())
            )
        }
    }
}

pub fn queue_selected_library(
    state: &mut ManageState,
    controller: &mut gdl_queue::QueueController,
) -> (usize, Option<i64>) {
    if controller.is_busy() {
        state.library_status =
            "Wait for the current download to finish before queueing a library item.".to_owned();
        return (0, None);
    }
    let Some(row) = state.library.get(state.selected_library as usize) else {
        state.library_status = "No library row selected.".to_owned();
        return (0, None);
    };
    // Rebuild from the whole stored record (command, output dir, tag,
    // account), not just the URL, like Python's queue_rows.
    let records = vec![row.clone()];
    let command_text = gdl_manage::library_records_to_database_text(&records);
    if command_text.trim().is_empty() {
        state.library_status = "Selected row has no saved command or URL.".to_owned();
        return (0, None);
    }
    if !controller.replace_editor_text(command_text) {
        state.library_status = "Could not parse the selected library entry.".to_owned();
        return (0, None);
    }
    let account = gdl_manage::common_account_profile_id(&records);
    let added = controller.jobs.len();
    state.library_status = format!("Queued {added} item(s) from library.");
    (added, account)
}

pub fn delete_selected_library(state: &mut ManageState, store: &FeatureStore) {
    let Some(id) = state.selected_library_id() else {
        state.library_status = "No library row selected.".to_owned();
        return;
    };
    match store.delete_library_entries(&[id]) {
        Ok(()) => {
            state.library_status = format!("Deleted library #{id}.");
            state.selected_library = -1;
            refresh_library(state, store);
        }
        Err(err) => {
            state.library_status = format!(
                "Library delete failed: {}",
                gdl_core::redact_sensitive_text(&err.to_string())
            )
        }
    }
}

pub fn refresh_history(state: &mut ManageState, store: &FeatureStore) {
    state.history = store.list_history(200, "").unwrap_or_default();
}

pub fn history_rows(state: &ManageState) -> Vec<String> {
    state
        .history
        .iter()
        .map(|row| {
            let time = row
                .get("occurred_at")
                .or_else(|| row.get("time"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let status = row.get("status").and_then(Value::as_str).unwrap_or("");
            let service = row.get("service").and_then(Value::as_str).unwrap_or("");
            let url = row.get("url").and_then(Value::as_str).unwrap_or("");
            format!("{time}  [{status}]  {service}  {url}")
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_labels_keep_python_order() {
        assert_eq!(
            management_tabs(false),
            [
                "Application and Files",
                "Library",
                "Schedules",
                "Clipboard URLs",
                "Accounts / Login"
            ]
        );
        assert_eq!(management_tabs(true)[1], "Library");
        assert_eq!(management_tabs(true)[4], "Akun / Login");
    }

    #[test]
    fn application_status_text_matches_python_wording() {
        let text = application_status_text("1.0.5", "", true, false, false);
        assert!(
            text.starts_with("GdlScrape 1.0.5\nGallery-dl module used by the GUI: unavailable")
        );
        assert!(text.contains("Download command: available"));
        assert!(text.contains("FFmpeg on PATH: not found; needed only for media conversion"));
        let text_id = application_status_text("1.0.5", "", false, true, true);
        assert!(text_id.contains("Program unduhan: tidak ditemukan"));
        assert!(text_id.contains("FFmpeg di PATH: ditemukan"));
        let probed = application_status_text("1.0.5", "1.32.14", true, true, false);
        assert!(probed.contains("Gallery-dl module used by the GUI: 1.32.14"));
        let probed_id = application_status_text("1.0.5", "1.32.14", true, true, true);
        assert!(probed_id.contains("Modul gallery-dl yang dipakai GUI: 1.32.14"));
    }

    #[test]
    fn account_site_labels_roundtrip_keys() {
        assert_eq!(account_site_label("pixiv"), "Pixiv (pixiv)");
        assert_eq!(account_site_label("twitter"), "Twitter / X (twitter)");
        assert_eq!(account_site_label("unknownsite"), "unknownsite");
        assert_eq!(account_site_key_from_label("Pixiv (pixiv)"), "pixiv");
        assert_eq!(
            account_site_key_from_label("Twitter / X (twitter)"),
            "twitter"
        );
        assert_eq!(account_site_key_from_label(" Pixiv (pixiv) "), "pixiv");
        assert_eq!(account_site_key_from_label("Danbooru"), "danbooru");
        assert!(account_site_model().iter().any(|s| s == "Pixiv (pixiv)"));
        assert!(account_site_keys().iter().any(|s| s == "pixiv"));
    }

    #[test]
    fn parse_module_version_extracts_bare_version() {
        assert_eq!(
            parse_module_version("1.32.14\n").as_deref(),
            Some("1.32.14")
        );
        assert_eq!(
            parse_module_version("gallery-dl 1.32.14\n").as_deref(),
            Some("1.32.14")
        );
        assert_eq!(parse_module_version(""), None);
        assert_eq!(parse_module_version("not a version\n"), None);
    }

    #[test]
    fn application_locations_text_matches_python_layout() {
        let text = application_locations_text(
            Some("gallery-dl"),
            None,
            false,
            "D:\\work\\downloads",
            "D:\\work\\appdata",
            None,
            false,
        );
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 5);
        assert_eq!(lines[0], "Download program: gallery-dl");
        assert_eq!(
            lines[1],
            "Config: Not selected; create/import through Config Maker"
        );
        assert_eq!(lines[2], "Shared download folder: D:\\work\\downloads");
        assert_eq!(lines[4], "FFmpeg: —");
        let with_config = application_locations_text(
            None,
            Some("D:\\work\\config.json"),
            true,
            "out",
            "app",
            Some("C:\\bin\\ffmpeg.exe"),
            false,
        );
        assert!(with_config.contains("Config: D:\\work\\config.json (file exists)"));
        assert!(with_config.starts_with("Download program: not found"));
    }

    #[test]
    fn command_available_and_find_on_path() {
        assert!(!command_available("", "C:\\bin"));
        assert!(!command_available("definitely-not-a-real-tool-xyz", ""));
        assert!(!command_available("missing\\tool.exe", "C:\\bin"));
        assert!(!command_available(
            "definitely-not-a-real-tool-xyz --version",
            ""
        ));
        assert_eq!(find_on_path("ffmpeg", ""), None);
        assert_eq!(find_on_path("", "C:\\bin"), None);
    }

    #[test]
    fn resolve_lexical_path_anchors_relative_paths() {
        let cwd = Path::new("D:\\work");
        assert_eq!(
            resolve_lexical_path("./downloads", cwd),
            "D:\\work\\downloads"
        );
        assert_eq!(resolve_lexical_path("a\\..\\b", cwd), "D:\\work\\b");
        if cfg!(windows) {
            assert_eq!(resolve_lexical_path("C:\\x\\y.json", cwd), "C:\\x\\y.json");
        }
    }

    #[test]
    fn unknown_account_site_has_guidance() {
        assert!(validate_account_site("pixv", &["pixiv".to_owned()]).contains("pixiv"));
    }

    #[test]
    fn auth_kind_round_trip() {
        assert_eq!(auth_label_to_kind("OAuth"), "oauth");
        assert_eq!(auth_kind_to_label("api_key"), "API key / token");
    }

    #[test]
    fn state_defaults_are_usable() {
        let state = ManageState::new();
        assert_eq!(state.schedule_mode, "interval");
        assert_eq!(state.schedule_interval, 60);
        assert!(state.schedule_enabled);
    }

    #[test]
    fn history_view_model_reads_sql_timestamp_column() {
        let mut state = ManageState::default();
        state.history.push(serde_json::json!({
            "occurred_at": "2025-01-02 03:04:05",
            "status": "done",
            "service": "pixiv",
            "url": "https://example.com/a"
        }));
        assert_eq!(
            history_rows(&state),
            ["2025-01-02 03:04:05  [done]  pixiv  https://example.com/a"]
        );
    }

    #[test]
    fn schedule_editor_reads_database_schema_and_round_trips_frequency_fields() {
        let record = serde_json::json!({
            "id": 4, "name": "weekly", "frequency": "weekly", "interval_minutes": 60,
            "time_of_day": "10:30", "weekdays": "0,2", "enabled": 1,
            "command_text": "https://example.com"
        });
        let mut state = ManageState::default();
        state.schedules.push(record);
        select_schedule(&mut state, 0);
        assert_eq!(state.schedule_mode, "weekly");
        assert_eq!(state.schedule_weekly_time, "10:30");
        assert_eq!(state.schedule_weekly, "0,2");
        let rows = schedule_rows(&state);
        assert_eq!(rows[0].c0.as_str(), "#4");
        assert_eq!(rows[0].c1.as_str(), "on");
        assert_eq!(rows[0].c2.as_str(), "weekly");
        assert_eq!(rows[0].c3.as_str(), "weekly");
        assert!(
            [
                rows[0].c0.as_str(),
                rows[0].c1.as_str(),
                rows[0].c3.as_str()
            ]
            .iter()
            .any(|field| !field.is_empty())
        );
    }

    #[test]
    fn library_rows_split_values_into_header_columns() {
        let mut state = ManageState::default();
        state.library.push(serde_json::json!({
            "id": 7,
            "title": "Artwork",
            "url": "https://example.com/a",
            "service": "pixiv",
            "tag": "fav",
            "last_status": "done",
            "last_downloaded": 3
        }));
        let rows = library_rows(&state);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].c0.as_str(), "#7");
        assert_eq!(rows[0].c1.as_str(), "Artwork");
        assert_eq!(rows[0].c2.as_str(), "pixiv");
        assert_eq!(rows[0].c3.as_str(), "fav");
        assert_eq!(rows[0].c4.as_str(), "done");
        assert_eq!(rows[0].c5.as_str(), "3");
        assert_eq!(rows[0].c6.as_str(), "https://example.com/a");
    }

    #[test]
    fn management_refresh_keeps_record_identity_when_the_list_reorders() {
        let dir =
            std::env::temp_dir().join(format!("gdl-app-selection-test-{}", std::process::id()));
        let store = FeatureStore::new(dir.join("features.sqlite3")).expect("store");
        let schedule = |name, next_run_at| {
            serde_json::json!({
                "name": name, "next_run_at": next_run_at, "command_text": "https://example.com/a"
            })
        };
        let first = store
            .save_schedule(&schedule("first", 10), None)
            .expect("first schedule");
        store
            .save_schedule(&schedule("second", 20), None)
            .expect("second schedule");
        let mut state = ManageState::default();
        refresh_schedules(&mut state, &store);
        select_schedule(&mut state, 0);
        state.schedule_name = "unsaved draft".to_owned();
        store.defer_schedule(first, 30.0).expect("reorder");
        refresh_schedules(&mut state, &store);
        assert_eq!(state.selected_schedule, 1);
        assert_eq!(state.selected_schedule_index_id(), Some(first));
        assert_eq!(state.schedule_name, "unsaved draft");
        store.delete_schedules(&[first]).expect("delete schedule");
        refresh_schedules(&mut state, &store);
        assert_eq!(state.selected_schedule, -1);
        assert!(state.schedule_command.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn advance_uses_the_saved_recurrence_and_reports_a_deleted_schedule() {
        let dir = std::env::temp_dir().join(format!("gdl-app-advance-test-{}", std::process::id()));
        let store = FeatureStore::new(dir.join("features.sqlite3")).expect("store");
        let id = store
            .save_schedule(
                &serde_json::json!({
                    "name": "Saved", "frequency": "interval",
                    "interval_minutes": 120, "next_run_at": 10
                }),
                None,
            )
            .expect("saved schedule");
        let mut state = ManageState::default();
        refresh_schedules(&mut state, &store);
        select_schedule(&mut state, 0);
        state.schedule_interval = 5;
        let before = now_seconds();
        advance_schedule(&mut state, &store);
        let next = state.schedules[0]["next_run_at"]
            .as_f64()
            .expect("next run");
        assert!(next >= before + 7200.0 && next <= now_seconds() + 7200.0);
        store.delete_schedules(&[id]).expect("delete schedule");
        defer_schedule(&mut state, &store);
        assert!(state.schedule_status.starts_with("Schedule defer failed"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn schedule_save_uses_feature_store_column_names() {
        let dir =
            std::env::temp_dir().join(format!("gdl-app-schedule-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp directory");
        let store = FeatureStore::new(dir.join("library.sqlite3")).expect("feature store");
        let mut state = ManageState {
            schedule_name: "weekly".to_owned(),
            schedule_command: "https://example.com/a".to_owned(),
            schedule_mode: "weekly".to_owned(),
            schedule_weekly: "mon,fri".to_owned(),
            schedule_weekly_time: "10:30".to_owned(),
            ..ManageState::default()
        };
        save_schedule(&mut state, &store, &mut |_, _| true);
        let saved = store.list_schedules().expect("schedule rows");
        assert_eq!(saved[0]["frequency"], "weekly");
        assert_eq!(saved[0]["weekdays"], "mon,fri");
        assert_eq!(saved[0]["time_of_day"], "10:30");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
