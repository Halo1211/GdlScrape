//! GUI-facing management helpers; persistence and policy live in `gdl_manage`
//! and `gdl_store`, with blocking operations kept out of Slint callbacks.

use std::path::{Path, PathBuf};

use gdl_manage::accounts::{
    self, AccountEditorState, ActivateProfileOutcome, DeleteProfileOutcome, ForgetSecretOutcome,
    ProfileForm, SaveProfileOutcome,
};
use gdl_store::FeatureStore;
use serde_json::Value;

fn now_seconds() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

fn next_run_for(state: &ManageState) -> f64 {
    let now = now_seconds();
    match state.schedule_mode.as_str() {
        "daily" => {
            let (h, m) = parse_hhmm(&state.schedule_daily).unwrap_or((9, 0));
            // simple: schedule for today at h:m, if passed then +24h
            let day = (now / 86400.0).floor() * 86400.0;
            let mut candidate = day + (h as f64) * 3600.0 + (m as f64) * 60.0;
            if candidate <= now {
                candidate += 86400.0;
            }
            candidate
        }
        "weekly" => {
            // simple: next occurrence in 7 days window
            let (h, m) = parse_hhmm(&state.schedule_weekly_time).unwrap_or((9, 0));
            let days = parse_weekdays(&state.schedule_weekly);
            let day_base = (now / 86400.0).floor() as i64;
            for offset in 0..8 {
                let day = day_base + offset;
                // 1970-01-01 was Thursday (4) in Python/chrono weekday mapping? Use chrono-like: Mon=0..Sun=6; epoch day 0 was Thursday.
                let weekday = ((day + 3).rem_euclid(7)) as u8; // 0=Mon..6=Sun
                if days.contains(&weekday) {
                    let candidate =
                        (day as f64) * 86400.0 + (h as f64) * 3600.0 + (m as f64) * 60.0;
                    if candidate > now {
                        return candidate;
                    }
                }
            }
            now + 86400.0
        }
        _ => now + (state.schedule_interval.max(1) as f64) * 60.0,
    }
}

fn parse_hhmm(value: &str) -> Option<(u32, u32)> {
    let (h, m) = value.trim().split_once(':')?;
    let h = h.parse().ok()?;
    let m = m.parse().ok()?;
    if h < 24 && m < 60 { Some((h, m)) } else { None }
}

fn parse_weekdays(value: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for part in value.split(',') {
        let p = part.trim().to_lowercase();
        let day = match p.as_str() {
            "mon" | "monday" | "1" => Some(0),
            "tue" | "tuesday" | "2" => Some(1),
            "wed" | "wednesday" | "3" => Some(2),
            "thu" | "thursday" | "4" => Some(3),
            "fri" | "friday" | "5" => Some(4),
            "sat" | "saturday" | "6" => Some(5),
            "sun" | "sunday" | "0" | "7" => Some(6),
            _ => None,
        };
        if let Some(d) = day
            && !out.contains(&d)
        {
            out.push(d);
        }
    }
    if out.is_empty() {
        out.push(0);
    }
    out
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
    let output = std::process::Command::new(executable)
        .arg("--version")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_module_version(&String::from_utf8_lossy(&output.stdout))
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
    state.accounts = store.list_accounts().unwrap_or_default();
    if state.selected_account < 0 || state.selected_account as usize >= state.accounts.len() {
        state.selected_account = -1;
    }
}

pub fn account_rows(state: &ManageState, active_id: Option<i64>) -> Vec<String> {
    state
        .accounts
        .iter()
        .map(|row| {
            let r = accounts::account_row(row, active_id);
            let active = if r.active { " [active]" } else { "" };
            format!(
                "#{}{}  {}  {}  {}  {}",
                r.id, active, r.name, r.site, r.method, r.detail
            )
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
    state.schedules = store.list_schedules().unwrap_or_default();
    if state.selected_schedule < 0 || state.selected_schedule as usize >= state.schedules.len() {
        state.selected_schedule = -1;
    }
}

pub fn schedule_rows(state: &ManageState) -> Vec<String> {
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
            format!(
                "#{}  {}  {}  {}  next: {}",
                id,
                if enabled { "on" } else { "off" },
                name,
                mode,
                next_text
            )
        })
        .collect()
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
    state.schedule_status = String::new();
}

pub fn save_schedule(state: &mut ManageState, store: &FeatureStore) {
    let command = match gdl_manage::prepare_schedule_commands(&state.schedule_command) {
        Ok(command) => command,
        Err(error) => {
            state.schedule_status = error;
            return;
        }
    };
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
        account_profile_id: None,
        command_text: command.raw,
    };
    let mut values = form
        .to_values(&command.safe)
        .as_object()
        .cloned()
        .unwrap_or_default();
    // preserve account_profile_id if editing
    if let Some(id) = existing
        && let Some(row) = state
            .schedules
            .iter()
            .find(|r| r.get("id").and_then(Value::as_i64) == Some(id))
        && let Some(v) = row.get("account_profile_id")
    {
        values.insert("account_profile_id".to_owned(), v.clone());
    }
    // compute next_run_at
    let next = next_run_for(state);
    values.insert("next_run_at".to_owned(), Value::from(next));
    match store.save_schedule(&Value::Object(values), existing) {
        Ok(id) => {
            state.schedule_status = format!("Saved schedule #{id}.");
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
        self.schedules
            .get(self.selected_schedule as usize)
            .and_then(|r| r.get("id").and_then(Value::as_i64))
    }
    pub fn selected_library_id(&self) -> Option<i64> {
        self.library
            .get(self.selected_library as usize)
            .and_then(|r| r.get("id").and_then(Value::as_i64))
    }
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
    let Some(id) = state.selected_schedule_index_id() else {
        state.schedule_status = "No schedule selected.".to_owned();
        return;
    };
    let next = next_run_for(state);
    match store.advance_schedule(id, next, Some(now_seconds())) {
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
    state.library = store
        .list_library(&state.library_search)
        .unwrap_or_default();
    if state.selected_library < 0 || state.selected_library as usize >= state.library.len() {
        state.selected_library = -1;
    }
}

pub fn library_rows(state: &ManageState) -> Vec<String> {
    state
        .library
        .iter()
        .map(|row| {
            let id = row.get("id").and_then(Value::as_i64).unwrap_or_default();
            let url = row.get("url").and_then(Value::as_str).unwrap_or("");
            let tag = row.get("tag").and_then(Value::as_str).unwrap_or("");
            let status = row.get("last_status").and_then(Value::as_str).unwrap_or("");
            format!("#{id}  [{status}]  {tag}  {url}")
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
) -> usize {
    if controller.active_workers > 0 {
        state.library_status =
            "Wait for the current download to finish before queueing a library item.".to_owned();
        return 0;
    }
    let Some(row) = state.library.get(state.selected_library as usize) else {
        state.library_status = "No library row selected.".to_owned();
        return 0;
    };
    let url = row.get("url").and_then(Value::as_str).unwrap_or("").trim();
    if url.is_empty() {
        state.library_status = "Selected row has no URL.".to_owned();
        return 0;
    }
    controller.editor_text = format!("{url}\n");
    controller.rebuild_from_text();
    let added = controller.jobs.len();
    state.library_status = format!("Queued {added} item(s) from library.");
    added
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

pub fn clear_history(state: &mut ManageState, store: &FeatureStore) {
    match store.clear_history() {
        Ok(()) => {
            state.history_status = "History cleared.".to_owned();
            state.history.clear();
        }
        Err(err) => {
            state.history_status = format!(
                "History clear failed: {}",
                gdl_core::redact_sensitive_text(&err.to_string())
            )
        }
    }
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
        assert!(schedule_rows(&state)[0].contains("weekly"));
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
        save_schedule(&mut state, &store);
        let saved = store.list_schedules().expect("schedule rows");
        assert_eq!(saved[0]["frequency"], "weekly");
        assert_eq!(saved[0]["weekdays"], "mon,fri");
        assert_eq!(saved[0]["time_of_day"], "10:30");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
