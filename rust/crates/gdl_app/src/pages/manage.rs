//! GUI-facing management helpers; persistence and policy live in `gdl_manage`
//! and `gdl_store`, with blocking operations kept out of Slint callbacks.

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
}

impl ManageState {
    pub fn new() -> Self {
        Self {
            schedule_name: "Daily archive check".to_owned(),
            schedule_mode: "interval".to_owned(),
            schedule_interval: 60,
            schedule_daily: "09:00".to_owned(),
            schedule_weekly: "mon".to_owned(),
            schedule_weekly_time: "09:00".to_owned(),
            schedule_enabled: true,
            ..Self::default()
        }
    }
}

/// Account and schedule table headings, kept in the same order as Python.
pub fn management_tabs(indonesian: bool) -> [&'static str; 6] {
    if indonesian {
        [
            "Aplikasi dan File",
            "Library",
            "Jadwal",
            "URL Clipboard",
            "Riwayat",
            "Akun / Login",
        ]
    } else {
        [
            "Application and Files",
            "Library",
            "Schedules",
            "Clipboard URLs",
            "History",
            "Accounts / Login",
        ]
    }
}

/// Validate a profile's extractor category using the shared management policy.
pub fn validate_account_site(site: &str, catalog: &[String]) -> String {
    gdl_manage::account_site_error(site, catalog)
}

pub fn account_site_model() -> Vec<String> {
    let mut sites = gdl_manage::installed_extractor_categories(None);
    sites.sort();
    sites.dedup();
    if !sites.iter().any(|s| s == "pixiv") {
        sites.insert(0, "pixiv".to_owned());
    }
    sites
}

pub fn auth_label_to_kind(label: &str) -> String {
    match label {
        "cookies.txt" => "cookies_file",
        "Username + password" => "username_password",
        "API key / token" => "api_key",
        "OAuth" => "oauth",
        _ => "browser",
    }
    .to_owned()
}

pub fn auth_kind_to_label(kind: &str) -> String {
    match kind {
        "cookies_file" => "cookies.txt",
        "username_password" => "Username + password",
        "api_key" => "API key / token",
        "oauth" => "OAuth",
        _ => "Browser cookies",
    }
    .to_owned()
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
    pub cookie_file: &'a str,
    pub secret_key: &'a str,
    pub oauth_instance: &'a str,
    pub cache_path: &'a str,
}

pub fn pull_account_form(state: &mut ManageState, values: &AccountFormValues<'_>) {
    state.account_form.name = values.name.to_owned();
    state.account_form.site = values.site.trim().to_lowercase();
    state.account_form.auth_kind = auth_label_to_kind(values.auth);
    state.account_form.username = values.username.to_owned();
    state.account_form.api_username = values.username.to_owned();
    state.account_form.password = values.password.to_owned();
    state.account_form.api_secret = values.password.to_owned();
    state.account_form.browser = values.browser.to_owned();
    state.account_form.browser_profile = values.browser_profile.to_owned();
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
    let catalog = account_site_model();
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
    state.schedule_daily = "09:00".to_owned();
    state.schedule_weekly = "mon".to_owned();
    state.schedule_weekly_time = "09:00".to_owned();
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
            management_tabs(false)[1..],
            [
                "Library",
                "Schedules",
                "Clipboard URLs",
                "History",
                "Accounts / Login"
            ]
        );
        assert_eq!(management_tabs(true)[1], "Library");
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
