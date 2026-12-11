//! Account-profile logic extracted from `_build_accounts_tab` closures.
//!
//! Widgets, QProcess and QNetworkAccessManager stay in the GUI; the profile
//! editor, secret-vault interplay, cache cleanup and argv preparation are
//! ported here with callback/message outcomes.

use std::path::{Path, PathBuf};

use gdl_core::{redact_sensitive_text, safe_expand_path, validate_cookies_txt};
use gdl_logic::{local_oauth_callback_url, oauth_flow_guidance};
use gdl_store::{FeatureStore, SecretVault};
use serde_json::{Map, Value};

use crate::helpers::{
    ACCOUNT_AUTH_LABELS, USERNAME_PASSWORD_SITES, account_action_argv, account_auth_label,
    account_site_error, browser_cookie_source, default_account_cache_path_in,
    split_browser_cookie_source,
};
use crate::python_compat::{python_int_value, python_text, python_text_or_empty};

/// A message the GUI would show in a message box.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UiMessage {
    pub title: String,
    pub message: String,
}

impl UiMessage {
    pub fn warning(title: &str, message: impl Into<String>) -> Self {
        Self {
            title: title.to_owned(),
            message: message.into(),
        }
    }

    pub fn information(title: &str, message: impl Into<String>) -> Self {
        Self::warning(title, message)
    }
}

/// All text fields of the account editor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileForm {
    pub name: String,
    pub site: String,
    pub auth_kind: String,
    pub browser: String,
    pub browser_profile: String,
    pub browser_domain: String,
    pub cookie_file: String,
    pub username: String,
    pub password: String,
    pub api_username: String,
    pub secret_key: String,
    pub api_secret: String,
    pub oauth_instance: String,
    pub cache_file: String,
}

impl Default for ProfileForm {
    fn default() -> Self {
        Self {
            name: String::new(),
            site: String::new(),
            auth_kind: "browser".to_owned(),
            browser: "chrome".to_owned(),
            browser_profile: String::new(),
            browser_domain: String::new(),
            cookie_file: String::new(),
            username: String::new(),
            password: String::new(),
            api_username: String::new(),
            secret_key: "api-key".to_owned(),
            api_secret: String::new(),
            oauth_instance: String::new(),
            cache_file: String::new(),
        }
    }
}

impl ProfileForm {
    /// `clear_form`: reset the editor to the defaults of a new profile.
    pub fn clear(&mut self) {
        self.name.clear();
        self.browser_profile.clear();
        self.browser_domain.clear();
        self.cookie_file.clear();
        self.username.clear();
        self.password.clear();
        self.api_username.clear();
        self.api_secret.clear();
        self.oauth_instance.clear();
        self.cache_file.clear();
        self.site = "pixiv".to_owned();
        self.browser = "chrome".to_owned();
        self.secret_key = "api-key".to_owned();
        self.auth_kind = "browser".to_owned();
    }
}

/// `load_selected`: copy one account record back into the editor.
pub fn load_profile(record: &Value, editor: &mut AccountEditorState, form: &mut ProfileForm) {
    let account_id = python_int_value(record.get("id").unwrap_or(&Value::Null)).unwrap_or(0);
    editor.current_id = Some(account_id);
    editor.current_ref = python_text_or_empty(record.get("secret_ref").unwrap_or(&Value::Null));
    editor.current_cache = python_text_or_empty(record.get("cache_file").unwrap_or(&Value::Null));
    form.name = python_text(record.get("name").unwrap_or(&Value::Null));
    let auth_kind = python_text_or_empty(record.get("auth_kind").unwrap_or(&Value::Null));
    form.auth_kind = if ACCOUNT_AUTH_LABELS
        .iter()
        .any(|(kind, _)| *kind == auth_kind)
    {
        auth_kind.clone()
    } else {
        // `kind.setCurrentIndex(max(0, findData(...)))` selects the first item.
        "browser".to_owned()
    };
    form.site = python_text_or_empty(record.get("site").unwrap_or(&Value::Null))
        .trim()
        .to_lowercase();
    let cookie_source = python_text_or_empty(record.get("cookie_source").unwrap_or(&Value::Null));
    let (browser_name, profile_name, domain_name) = split_browser_cookie_source(&cookie_source);
    if !browser_name.is_empty() {
        form.browser = browser_name;
    }
    form.browser_profile = profile_name;
    form.browser_domain = domain_name;
    form.cookie_file = if auth_kind == "cookies_file" {
        cookie_source
    } else {
        String::new()
    };
    form.username = python_text(record.get("username").unwrap_or(&Value::Null));
    form.api_username = form.username.clone();
    let secret_key = python_text_or_empty(record.get("secret_key").unwrap_or(&Value::Null));
    form.secret_key = if secret_key.is_empty() {
        "api-key".to_owned()
    } else {
        secret_key
    };
    form.password.clear();
    form.api_secret.clear();
    form.oauth_instance =
        python_text_or_empty(record.get("oauth_instance").unwrap_or(&Value::Null));
    form.cache_file = editor.current_cache.clone();
}

/// One row of the account table (`refresh`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountRow {
    pub id: i64,
    pub active: bool,
    pub name: String,
    pub site: String,
    pub method: String,
    pub detail: String,
}

/// Build one account table row, including the auth-method detail column.
pub fn account_row(record: &Value, active_account_profile_id: Option<i64>) -> AccountRow {
    let id = python_int_value(record.get("id").unwrap_or(&Value::Null)).unwrap_or(0);
    let auth_kind = python_text_or_empty(record.get("auth_kind").unwrap_or(&Value::Null));
    let detail = if matches!(auth_kind.as_str(), "browser" | "cookies_file") {
        python_text_or_empty(record.get("cookie_source").unwrap_or(&Value::Null))
    } else if auth_kind == "oauth" {
        let instance = python_text_or_empty(record.get("oauth_instance").unwrap_or(&Value::Null));
        if instance.is_empty() {
            "Browser authorization".to_owned()
        } else {
            instance
        }
    } else {
        let username = python_text_or_empty(record.get("username").unwrap_or(&Value::Null));
        if username.is_empty() {
            "Stored securely".to_owned()
        } else {
            username
        }
    };
    AccountRow {
        id,
        active: active_account_profile_id == Some(id),
        name: python_text(record.get("name").unwrap_or(&Value::Null)),
        site: python_text(record.get("site").unwrap_or(&Value::Null)),
        method: account_auth_label(&auth_kind).to_owned(),
        detail,
    }
}

/// Editor bookkeeping (`current_id`, `current_ref`, `current_cache`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccountEditorState {
    pub current_id: Option<i64>,
    pub current_ref: String,
    pub current_cache: String,
}

impl AccountEditorState {
    pub fn clear(&mut self) {
        self.current_id = None;
        self.current_ref.clear();
        self.current_cache.clear();
    }
}

/// Result of [`save_profile`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SaveProfileOutcome {
    Saved {
        account_id: i64,
        profile_name: String,
        cache_path: String,
        secret_ref: String,
        warnings: Vec<UiMessage>,
    },
    Rejected(UiMessage),
    Cancelled,
}

/// `save()` of the account editor: validate, update the vault, persist.
///
/// `confirm` answers yes/no questions (`QMessageBox.question`).
pub fn save_profile(
    store: &FeatureStore,
    vault: &SecretVault,
    editor: &mut AccountEditorState,
    form: &mut ProfileForm,
    site_catalog: &[String],
    account_cache_dir: &Path,
    confirm: &mut dyn FnMut(&str, &str) -> bool,
) -> SaveProfileOutcome {
    let auth_kind = form.auth_kind.clone();
    let category = form.site.trim().to_lowercase();
    let site_problem = account_site_error(&category, site_catalog);
    if !site_problem.is_empty() {
        return SaveProfileOutcome::Rejected(UiMessage::warning("Account profile", site_problem));
    }
    let needs_secret = matches!(auth_kind.as_str(), "username_password" | "api_key");
    if auth_kind == "username_password" && !USERNAME_PASSWORD_SITES.contains(&category.as_str()) {
        let message = format!(
            "gallery-dl does not document direct username/password login for {category}. \
             Browser cookies are usually more reliable. Save this advanced profile anyway?"
        );
        if !confirm("Username/password support", &message) {
            return SaveProfileOutcome::Cancelled;
        }
    }
    if auth_kind == "oauth"
        && let Err(error) = crate::helpers::oauth_target(&category, &form.oauth_instance)
    {
        return SaveProfileOutcome::Rejected(UiMessage::warning("OAuth", error));
    }
    if auth_kind == "cookies_file" {
        let path = safe_expand_path(form.cookie_file.trim());
        let (valid, message) = validate_cookies_txt(&path.to_string_lossy());
        if !valid {
            return SaveProfileOutcome::Rejected(UiMessage::warning("cookies.txt", message));
        }
    }
    if auth_kind == "username_password" && form.username.trim().is_empty() {
        return SaveProfileOutcome::Rejected(UiMessage::warning(
            "Account profile",
            "Username is required for this login method.",
        ));
    }
    let entered_secret = if auth_kind == "username_password" {
        form.password.clone()
    } else {
        form.api_secret.clone()
    };
    let old_reference = editor.current_ref.clone();
    let mut reference = if needs_secret {
        old_reference.clone()
    } else {
        String::new()
    };
    let mut previous_secret: Option<String> = None;
    let mut wrote_secret = false;
    if needs_secret && !entered_secret.is_empty() {
        if !vault.available() {
            return SaveProfileOutcome::Rejected(UiMessage::warning(
                "Secure storage unavailable",
                "No OS-protected secret storage is available on this computer.",
            ));
        }
        if reference.is_empty() {
            reference = SecretVault::new_reference();
        }
        if !old_reference.is_empty() && reference == old_reference {
            match vault.get(&old_reference) {
                Ok(secret) => previous_secret = secret,
                Err(error) => {
                    return SaveProfileOutcome::Rejected(UiMessage::warning(
                        "Secure storage unavailable",
                        redact_sensitive_text(&error),
                    ));
                }
            }
        }
        if let Err(error) = vault.set(&reference, &entered_secret) {
            return SaveProfileOutcome::Rejected(UiMessage::warning(
                "Secure storage unavailable",
                redact_sensitive_text(&error),
            ));
        }
        wrote_secret = true;
    }
    if needs_secret && reference.is_empty() {
        let field_name = if auth_kind == "username_password" {
            "password"
        } else {
            "API key / token"
        };
        return SaveProfileOutcome::Rejected(UiMessage::warning(
            "Account profile",
            format!("Enter the {field_name}."),
        ));
    }
    let cache_path = if !editor.current_cache.is_empty() {
        editor.current_cache.clone()
    } else if !form.cache_file.trim().is_empty() {
        form.cache_file.trim().to_owned()
    } else {
        default_account_cache_path_in(account_cache_dir, &category)
            .to_string_lossy()
            .into_owned()
    };
    let profile_name = if form.name.trim().is_empty() {
        format!("{category} \u{2014} {}", account_auth_label(&auth_kind))
    } else {
        form.name.trim().to_owned()
    };
    let cookie_source = match auth_kind.as_str() {
        "browser" => {
            match browser_cookie_source(&form.browser, &form.browser_profile, &form.browser_domain)
            {
                Ok(source) => source,
                Err(error) => {
                    return SaveProfileOutcome::Rejected(UiMessage::warning(
                        "Browser cookies",
                        error,
                    ));
                }
            }
        }
        "cookies_file" => safe_expand_path(form.cookie_file.trim())
            .to_string_lossy()
            .into_owned(),
        _ => String::new(),
    };
    let username = if auth_kind == "username_password" {
        form.username.trim().to_owned()
    } else if auth_kind == "api_key" {
        form.api_username.trim().to_owned()
    } else {
        String::new()
    };
    let secret_key = if auth_kind == "username_password" {
        "password".to_owned()
    } else {
        let text = form.secret_key.trim();
        if text.is_empty() {
            "api-key".to_owned()
        } else {
            text.to_owned()
        }
    };
    let oauth_instance = if auth_kind == "oauth" {
        form.oauth_instance.trim().to_owned()
    } else {
        String::new()
    };
    let mut values = Map::new();
    values.insert("name".to_owned(), Value::String(profile_name.clone()));
    values.insert("site".to_owned(), Value::String(category.clone()));
    values.insert("auth_kind".to_owned(), Value::String(auth_kind.clone()));
    values.insert("username".to_owned(), Value::String(username));
    values.insert("cookie_source".to_owned(), Value::String(cookie_source));
    values.insert("secret_key".to_owned(), Value::String(secret_key));
    values.insert("secret_ref".to_owned(), Value::String(reference.clone()));
    values.insert("oauth_instance".to_owned(), Value::String(oauth_instance));
    values.insert("cache_file".to_owned(), Value::String(cache_path.clone()));
    let account_id = match store.save_account(&Value::Object(values), editor.current_id) {
        Ok(id) => id,
        Err(error) => {
            if wrote_secret {
                if !old_reference.is_empty()
                    && reference == old_reference
                    && previous_secret.is_some()
                {
                    let _ = vault.set(
                        &old_reference,
                        previous_secret.as_deref().unwrap_or_default(),
                    );
                } else {
                    let _ = vault.delete(&reference);
                }
            }
            return SaveProfileOutcome::Rejected(UiMessage::warning(
                "Account profile",
                redact_sensitive_text(&error),
            ));
        }
    };
    editor.current_id = Some(account_id);
    let mut warnings = Vec::new();
    if !old_reference.is_empty()
        && !needs_secret
        && let Err(error) = vault.delete(&old_reference)
    {
        warnings.push(UiMessage::warning(
            "Account profile",
            format!(
                "The profile was saved, but its old secret could not be removed: {}",
                redact_sensitive_text(&error)
            ),
        ));
    }
    editor.current_ref = reference.clone();
    editor.current_cache = cache_path.clone();
    form.name = profile_name.clone();
    form.cache_file = cache_path.clone();
    form.password.clear();
    form.api_secret.clear();
    SaveProfileOutcome::Saved {
        account_id,
        profile_name,
        cache_path,
        secret_ref: reference,
        warnings,
    }
}

/// Result of [`activate_profile`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActivateProfileOutcome {
    Ignored,
    Activated { account_id: i64 },
    Warning(UiMessage),
}

fn read_account(store: &FeatureStore, account_id: Option<i64>) -> Result<Option<Value>, UiMessage> {
    store.account(account_id).map_err(|error| {
        UiMessage::warning("Account profile", redact_sensitive_text(&error.to_string()))
    })
}

/// `activate()`: make the selected profile active after checking its secret.
pub fn activate_profile(
    store: &FeatureStore,
    vault: &SecretVault,
    editor: &AccountEditorState,
) -> ActivateProfileOutcome {
    let Some(account_id) = editor.current_id.filter(|id| *id != 0) else {
        return ActivateProfileOutcome::Ignored;
    };
    let record = match read_account(store, Some(account_id)) {
        Ok(Some(record)) => record,
        Ok(None) => return ActivateProfileOutcome::Ignored,
        Err(message) => return ActivateProfileOutcome::Warning(message),
    };
    let auth_kind = python_text_or_empty(record.get("auth_kind").unwrap_or(&Value::Null));
    if matches!(auth_kind.as_str(), "username_password" | "api_key") {
        let secret_ref = python_text_or_empty(record.get("secret_ref").unwrap_or(&Value::Null));
        match vault.get(&secret_ref) {
            Ok(secret) => {
                if secret.is_none_or(|value| value.is_empty()) {
                    return ActivateProfileOutcome::Warning(UiMessage::warning(
                        "Account profile",
                        "This profile has no stored password/token. Enter it and save first.",
                    ));
                }
            }
            Err(error) => {
                return ActivateProfileOutcome::Warning(UiMessage::warning(
                    "Secure storage",
                    redact_sensitive_text(&error),
                ));
            }
        }
    }
    if auth_kind == "oauth"
        && !safe_expand_path(&python_text_or_empty(
            record.get("cache_file").unwrap_or(&Value::Null),
        ))
        .is_file()
    {
        return ActivateProfileOutcome::Warning(UiMessage::warning(
            "OAuth",
            "Connect OAuth first; this profile does not have an OAuth cache yet.",
        ));
    }
    ActivateProfileOutcome::Activated { account_id }
}

/// Result of [`forget_secret`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ForgetSecretOutcome {
    Ignored,
    Removed,
    Information(UiMessage),
    Warning(UiMessage),
}

/// `forget_secret()`: remove the stored password/token of the selected profile.
pub fn forget_secret(
    store: &FeatureStore,
    vault: &SecretVault,
    editor: &mut AccountEditorState,
    form: &mut ProfileForm,
    confirm: &mut dyn FnMut(&str, &str) -> bool,
) -> ForgetSecretOutcome {
    let Some(account_id) = editor.current_id.filter(|id| *id != 0) else {
        return ForgetSecretOutcome::Information(UiMessage::information(
            "Stored credential",
            "This profile has no stored password or token.",
        ));
    };
    if editor.current_ref.is_empty() {
        return ForgetSecretOutcome::Information(UiMessage::information(
            "Stored credential",
            "This profile has no stored password or token.",
        ));
    }
    if !confirm(
        "Forget stored credential",
        "Remove the stored password/API token? The profile will not work until a new value is saved.",
    ) {
        return ForgetSecretOutcome::Ignored;
    }
    let old_reference = editor.current_ref.clone();
    let mut record = match read_account(store, Some(account_id)) {
        Ok(Some(record)) => record,
        Ok(None) => return ForgetSecretOutcome::Ignored,
        Err(message) => return ForgetSecretOutcome::Warning(message),
    };
    if let Some(object) = record.as_object_mut() {
        object.insert("secret_ref".to_owned(), Value::String(String::new()));
    }
    let persisted = match store.save_account(&record, Some(account_id)) {
        Ok(_) => vault.delete(&old_reference),
        Err(error) => Err(error),
    };
    if let Err(error) = persisted {
        // If the vault deletion failed, it still contains the secret; restore
        // the metadata reference so the profile remains usable.
        if !old_reference.is_empty()
            && let Some(object) = record.as_object_mut()
        {
            object.insert("secret_ref".to_owned(), Value::String(old_reference));
            let _ = store.save_account(&record, Some(account_id));
        }
        return ForgetSecretOutcome::Warning(UiMessage::warning(
            "Stored credential",
            redact_sensitive_text(&error),
        ));
    }
    editor.current_ref.clear();
    form.password.clear();
    form.api_secret.clear();
    ForgetSecretOutcome::Removed
}

/// Result of [`delete_profile`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeleteProfileOutcome {
    Ignored,
    Deleted {
        account_id: i64,
        warnings: Vec<UiMessage>,
    },
    Warning(UiMessage),
}

fn resolved(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| {
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(path))
                .unwrap_or_else(|_| path.to_path_buf())
        }
    })
}

fn same_path(left: &Path, right: &Path) -> bool {
    #[cfg(windows)]
    {
        // Python's WindowsPath compares case-insensitively.
        left.to_string_lossy().to_lowercase() == right.to_string_lossy().to_lowercase()
    }
    #[cfg(not(windows))]
    {
        left == right
    }
}

/// `delete()`: remove the profile, its secrets and its managed private cache.
#[allow(clippy::too_many_arguments)]
pub fn delete_profile(
    store: &FeatureStore,
    vault: &SecretVault,
    editor: &mut AccountEditorState,
    form: &mut ProfileForm,
    active_account_profile_id: &mut Option<i64>,
    account_cache_dir: &Path,
    confirm: &mut dyn FnMut(&str, &str) -> bool,
) -> DeleteProfileOutcome {
    let Some(account_id) = editor.current_id.filter(|id| *id != 0) else {
        return DeleteProfileOutcome::Ignored;
    };
    if !confirm(
        "Delete account profile",
        "Delete this profile, its stored password/token, and its managed private cache?",
    ) {
        return DeleteProfileOutcome::Ignored;
    }
    let cache_path = editor.current_cache.clone();
    let references = match store.delete_accounts(&[account_id]) {
        Ok(references) => references,
        Err(error) => {
            return DeleteProfileOutcome::Warning(UiMessage::warning(
                "Account profile",
                redact_sensitive_text(&error.to_string()),
            ));
        }
    };
    let mut cleanup_errors: Vec<String> = Vec::new();
    for reference in references {
        if let Err(error) = vault.delete(&reference) {
            cleanup_errors.push(redact_sensitive_text(&error));
        }
    }
    if !cache_path.is_empty() {
        let target = resolved(&safe_expand_path(&cache_path));
        if target
            .parent()
            .is_some_and(|parent| same_path(parent, &resolved(account_cache_dir)))
            && let Err(error) = std::fs::remove_file(&target)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            cleanup_errors.push(format!(
                "Private cache: {}",
                redact_sensitive_text(&error.to_string())
            ));
        }
    }
    if *active_account_profile_id == Some(account_id) {
        *active_account_profile_id = None;
    }
    editor.clear();
    form.clear();
    let warnings = if cleanup_errors.is_empty() {
        Vec::new()
    } else {
        vec![UiMessage::warning(
            "Account profile",
            format!(
                "The profile was deleted, but secure-secret cleanup failed:\n{}",
                cleanup_errors.join("\n")
            ),
        )]
    };
    DeleteProfileOutcome::Deleted {
        account_id,
        warnings,
    }
}

/// A gallery-dl process invocation prepared for the GUI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedAccountAction {
    pub argv: Vec<String>,
    pub label: String,
    pub oauth_site: String,
    pub initial_output: String,
}

/// Result of [`prepare_account_action`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AccountActionOutcome {
    Cancelled,
    Warning(UiMessage),
    Ready(PreparedAccountAction),
}

fn action_label(action: &str) -> String {
    match action {
        "oauth" => "OAuth",
        "status" => "Cache check",
        "clear_site" => "Site cache cleanup",
        "clear_all" => "Profile cache cleanup",
        "clear_expired" => "Expired cache cleanup",
        "vacuum" => "Cache optimization",
        other => other,
    }
    .to_owned()
}

/// `run_account_action()` before the QProcess is started.
pub fn prepare_account_action(
    gdl_command: &str,
    config_path: Option<&str>,
    record: &Value,
    action: &str,
    confirm: &mut dyn FnMut(&str, &str) -> bool,
) -> AccountActionOutcome {
    let auth_kind = python_text(record.get("auth_kind").unwrap_or(&Value::Null));
    let site = python_text(record.get("site").unwrap_or(&Value::Null));
    if action == "oauth" && auth_kind != "oauth" {
        return AccountActionOutcome::Warning(UiMessage::warning(
            "OAuth",
            "Choose OAuth as the login method and save the profile first.",
        ));
    }
    if matches!(action, "clear_site" | "clear_all") {
        let scope_text = if action == "clear_site" {
            site.clone()
        } else {
            "everything in this profile's private cache".to_owned()
        };
        if !confirm(
            "Clear account cache",
            &format!("Clear {scope_text}? You may need to log in or connect OAuth again."),
        ) {
            return AccountActionOutcome::Cancelled;
        }
    }
    let prepared = (|| -> Result<PreparedAccountAction, String> {
        let raw_cache_path = python_text_or_empty(record.get("cache_file").unwrap_or(&Value::Null));
        let raw_cache_path = raw_cache_path.trim();
        if raw_cache_path.is_empty() {
            return Err("The account profile has no private cache path".to_owned());
        }
        let cache_path = safe_expand_path(raw_cache_path);
        if let Some(parent) = cache_path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let mut config = config_path.unwrap_or("").to_owned();
        if !config.is_empty() {
            let expanded = safe_expand_path(&config);
            config = if expanded.is_file() {
                expanded.to_string_lossy().into_owned()
            } else {
                String::new()
            };
        }
        let oauth_instance =
            python_text_or_empty(record.get("oauth_instance").unwrap_or(&Value::Null));
        let argv = account_action_argv(
            gdl_command,
            action,
            &site,
            &cache_path.to_string_lossy(),
            &oauth_instance,
            &config,
        )?;
        let label = action_label(action);
        let oauth_site = if action == "oauth" {
            site.clone()
        } else {
            String::new()
        };
        let initial_output = if action == "oauth" {
            let guidance = oauth_flow_guidance(&site)?;
            format!(
                "Starting gallery-dl OAuth. Complete authorization in the browser that opens.\n\
                 Do not share authorization codes or token output.\n\n{guidance}\n\n"
            )
        } else {
            format!("{label}\u{2026}\n\n")
        };
        Ok(PreparedAccountAction {
            argv,
            label,
            oauth_site,
            initial_output,
        })
    })();
    match prepared {
        Ok(action) => AccountActionOutcome::Ready(action),
        Err(error) => AccountActionOutcome::Warning(UiMessage::warning("Account action", error)),
    }
}

/// Result of [`submit_oauth_response`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OAuthResponseOutcome {
    Ignored,
    /// Write the text to gallery-dl's stdin (Pixiv code).
    WriteToStdin(String),
    /// Deliver this callback URL with an HTTP GET.
    Callback(String),
    /// Append this text to the process output.
    Message(String),
}

/// Output after a Pixiv authorization code is written to stdin.
pub const PIXIV_CODE_SENT: &str = "Pixiv code sent to gallery-dl.\n";
/// Output when the local callback URL was delivered.
pub const LOCAL_CALLBACK_DELIVERED: &str = "Local callback delivered to gallery-dl.\n";
/// Output when the local callback request failed.
pub const LOCAL_CALLBACK_FAILED: &str =
    "Local callback could not be delivered. Check that OAuth is still waiting.\n";

/// `submit_oauth_response()` without the network request.
pub fn submit_oauth_response(
    action: &str,
    oauth_site: &str,
    process_running: bool,
    value: &str,
) -> OAuthResponseOutcome {
    let value = value.trim();
    if value.is_empty() || !process_running || action != "OAuth" {
        return OAuthResponseOutcome::Ignored;
    }
    if oauth_site == "pixiv" {
        return OAuthResponseOutcome::WriteToStdin(format!("{value}\n"));
    }
    match local_oauth_callback_url(oauth_site, value) {
        Err(error) => OAuthResponseOutcome::Message(format!("{error}\n")),
        Ok(url) => OAuthResponseOutcome::Callback(url),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gdl_store::secure_vault::KeyringBackend;
    use serde_json::json;
    use std::collections::HashMap;
    use std::sync::Mutex;

    #[derive(Default)]
    struct RecordingKeyring {
        values: Mutex<HashMap<String, String>>,
        sets: Mutex<Vec<(String, String)>>,
        deletes: Mutex<Vec<String>>,
        gets: Mutex<Vec<String>>,
    }

    impl KeyringBackend for RecordingKeyring {
        fn get(&self, reference: &str) -> Result<Option<String>, String> {
            self.gets
                .lock()
                .map_err(|error| error.to_string())?
                .push(reference.to_owned());
            Ok(self
                .values
                .lock()
                .map_err(|error| error.to_string())?
                .get(reference)
                .cloned())
        }
        fn set(&self, reference: &str, secret: &str) -> Result<(), String> {
            self.sets
                .lock()
                .map_err(|error| error.to_string())?
                .push((reference.to_owned(), secret.to_owned()));
            self.values
                .lock()
                .map_err(|error| error.to_string())?
                .insert(reference.to_owned(), secret.to_owned());
            Ok(())
        }
        fn delete(&self, reference: &str) -> Result<(), String> {
            self.deletes
                .lock()
                .map_err(|error| error.to_string())?
                .push(reference.to_owned());
            self.values
                .lock()
                .map_err(|error| error.to_string())?
                .remove(reference);
            Ok(())
        }
    }

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "gdl-manage-accounts-{}-{label}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn setup(
        label: &str,
    ) -> (
        PathBuf,
        FeatureStore,
        SecretVault,
        std::sync::Arc<RecordingKeyring>,
    ) {
        let dir = temp_dir(label);
        let store = FeatureStore::new(dir.join("library.sqlite3")).expect("store");
        let backend = std::sync::Arc::new(RecordingKeyring::default());
        struct Shared(std::sync::Arc<RecordingKeyring>);
        impl KeyringBackend for Shared {
            fn get(&self, reference: &str) -> Result<Option<String>, String> {
                self.0.get(reference)
            }
            fn set(&self, reference: &str, secret: &str) -> Result<(), String> {
                self.0.set(reference, secret)
            }
            fn delete(&self, reference: &str) -> Result<(), String> {
                self.0.delete(reference)
            }
        }
        let vault = SecretVault::with_backend(
            dir.join("vault.json"),
            Some(Box::new(Shared(backend.clone()))),
        );
        (dir, store, vault, backend)
    }

    fn catalog() -> Vec<String> {
        crate::helpers::installed_extractor_categories(None)
    }

    fn yes(_title: &str, _message: &str) -> bool {
        true
    }

    fn no(_title: &str, _message: &str) -> bool {
        false
    }

    #[test]
    fn username_password_profile_saves_password_only_to_vault() {
        let (dir, store, vault, backend) = setup("password");
        let mut editor = AccountEditorState::default();
        let mut form = ProfileForm {
            site: "danbooru".to_owned(),
            auth_kind: "username_password".to_owned(),
            username: "alice".to_owned(),
            password: "vault-only-password".to_owned(),
            ..ProfileForm::default()
        };
        let outcome = save_profile(
            &store,
            &vault,
            &mut editor,
            &mut form,
            &catalog(),
            &dir.join("account-cache"),
            &mut yes,
        );
        let SaveProfileOutcome::Saved { secret_ref, .. } = outcome else {
            panic!("expected saved");
        };
        let account = store.list_accounts().expect("accounts")[0].clone();
        assert_eq!(account["site"], "danbooru");
        assert_eq!(account["username"], "alice");
        assert_eq!(account["secret_ref"], secret_ref);
        assert!(!account.to_string().contains("vault-only-password"));
        let sets = backend.sets.lock().expect("sets").clone();
        assert_eq!(
            sets,
            [(secret_ref.clone(), "vault-only-password".to_owned())]
        );
        assert_eq!(
            vault.get(&secret_ref).expect("vault get").as_deref(),
            Some("vault-only-password")
        );
        assert_eq!(editor.current_id, Some(1));
        assert!(form.password.is_empty());
        assert_eq!(form.name, "danbooru \u{2014} Username + password");
        assert!(
            form.cache_file
                .starts_with(dir.join("account-cache").to_string_lossy().as_ref())
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn browser_profile_builds_cookie_source_and_cache_path() {
        let (dir, store, vault, _backend) = setup("browser");
        let mut editor = AccountEditorState::default();
        let mut form = ProfileForm {
            site: "pixiv".to_owned(),
            auth_kind: "browser".to_owned(),
            browser: "edge".to_owned(),
            browser_profile: "Profile 2".to_owned(),
            browser_domain: ".twitter.com".to_owned(),
            ..ProfileForm::default()
        };
        let outcome = save_profile(
            &store,
            &vault,
            &mut editor,
            &mut form,
            &catalog(),
            &dir.join("account-cache"),
            &mut yes,
        );
        assert!(matches!(outcome, SaveProfileOutcome::Saved { .. }));
        let account = store.list_accounts().expect("accounts")[0].clone();
        assert_eq!(account["cookie_source"], "edge/.twitter.com:Profile 2");
        assert!(account["cache_file"].as_str().is_some_and(|path| {
            path.starts_with(dir.join("account-cache").to_string_lossy().as_ref())
        }));
        assert_eq!(account["secret_ref"], "");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn invalid_site_is_rejected_with_a_suggestion() {
        let (dir, store, vault, _backend) = setup("site");
        let mut editor = AccountEditorState::default();
        let mut form = ProfileForm {
            site: "pixvi".to_owned(),
            ..ProfileForm::default()
        };
        let outcome = save_profile(
            &store,
            &vault,
            &mut editor,
            &mut form,
            &catalog(),
            &dir.join("account-cache"),
            &mut yes,
        );
        let SaveProfileOutcome::Rejected(message) = outcome else {
            panic!("expected rejection");
        };
        assert_eq!(message.title, "Account profile");
        assert!(message.message.contains("pixiv"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn invalid_cookies_file_is_rejected() {
        let (dir, store, vault, _backend) = setup("cookies");
        let mut editor = AccountEditorState::default();
        let mut form = ProfileForm {
            site: "pixiv".to_owned(),
            auth_kind: "cookies_file".to_owned(),
            cookie_file: dir.join("missing.txt").to_string_lossy().into_owned(),
            ..ProfileForm::default()
        };
        let outcome = save_profile(
            &store,
            &vault,
            &mut editor,
            &mut form,
            &catalog(),
            &dir.join("account-cache"),
            &mut yes,
        );
        let SaveProfileOutcome::Rejected(message) = outcome else {
            panic!("expected rejection");
        };
        assert_eq!(message.title, "cookies.txt");
        assert_eq!(message.message, "cookies.txt file does not exist.");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn invalid_oauth_instance_is_rejected() {
        let (dir, store, vault, _backend) = setup("oauth");
        let mut editor = AccountEditorState::default();
        let mut form = ProfileForm {
            site: "mastodon".to_owned(),
            auth_kind: "oauth".to_owned(),
            oauth_instance: "not a host".to_owned(),
            ..ProfileForm::default()
        };
        let outcome = save_profile(
            &store,
            &vault,
            &mut editor,
            &mut form,
            &catalog(),
            &dir.join("account-cache"),
            &mut yes,
        );
        let SaveProfileOutcome::Rejected(message) = outcome else {
            panic!("expected rejection");
        };
        assert_eq!(message.title, "OAuth");
        assert!(message.message.contains("Mastodon instance"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn undocumented_username_password_site_asks_before_saving() {
        let (dir, store, vault, _backend) = setup("advanced");
        let mut editor = AccountEditorState::default();
        let mut form = ProfileForm {
            site: "pixiv".to_owned(),
            auth_kind: "username_password".to_owned(),
            username: "alice".to_owned(),
            password: "secret".to_owned(),
            ..ProfileForm::default()
        };
        let mut asked = Vec::new();
        let mut confirm = |title: &str, message: &str| {
            asked.push((title.to_owned(), message.to_owned()));
            false
        };
        let outcome = save_profile(
            &store,
            &vault,
            &mut editor,
            &mut form,
            &catalog(),
            &dir.join("account-cache"),
            &mut confirm,
        );
        assert_eq!(outcome, SaveProfileOutcome::Cancelled);
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].0, "Username/password support");
        assert!(store.list_accounts().expect("accounts").is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn missing_username_or_secret_is_rejected() {
        let (dir, store, vault, _backend) = setup("missing");
        let mut editor = AccountEditorState::default();
        let mut form = ProfileForm {
            site: "danbooru".to_owned(),
            auth_kind: "username_password".to_owned(),
            ..ProfileForm::default()
        };
        let outcome = save_profile(
            &store,
            &vault,
            &mut editor,
            &mut form,
            &catalog(),
            &dir.join("account-cache"),
            &mut yes,
        );
        assert_eq!(
            outcome,
            SaveProfileOutcome::Rejected(UiMessage::warning(
                "Account profile",
                "Username is required for this login method."
            ))
        );
        form.username = "alice".to_owned();
        let outcome = save_profile(
            &store,
            &vault,
            &mut editor,
            &mut form,
            &catalog(),
            &dir.join("account-cache"),
            &mut yes,
        );
        assert_eq!(
            outcome,
            SaveProfileOutcome::Rejected(UiMessage::warning(
                "Account profile",
                "Enter the password."
            ))
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn api_key_profile_uses_the_selected_secret_option() {
        let (dir, store, vault, _backend) = setup("api");
        let mut editor = AccountEditorState::default();
        let mut form = ProfileForm {
            site: "danbooru".to_owned(),
            auth_kind: "api_key".to_owned(),
            api_username: "alice".to_owned(),
            secret_key: "token".to_owned(),
            api_secret: "api-token".to_owned(),
            ..ProfileForm::default()
        };
        let outcome = save_profile(
            &store,
            &vault,
            &mut editor,
            &mut form,
            &catalog(),
            &dir.join("account-cache"),
            &mut yes,
        );
        assert!(matches!(outcome, SaveProfileOutcome::Saved { .. }));
        let account = store.list_accounts().expect("accounts")[0].clone();
        assert_eq!(account["secret_key"], "token");
        assert_eq!(account["username"], "alice");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn activation_requires_a_stored_secret_and_an_oauth_cache() {
        let (dir, store, vault, _backend) = setup("activate");
        let account_id = store
            .save_account(
                &json!({
                    "name": "A",
                    "site": "danbooru",
                    "auth_kind": "username_password",
                    "secret_ref": "account:missing",
                }),
                None,
            )
            .expect("account");
        let editor = AccountEditorState {
            current_id: Some(account_id),
            ..AccountEditorState::default()
        };
        assert_eq!(
            activate_profile(&store, &vault, &editor),
            ActivateProfileOutcome::Warning(UiMessage::warning(
                "Account profile",
                "This profile has no stored password/token. Enter it and save first."
            ))
        );
        let oauth_id = store
            .save_account(
                &json!({
                    "name": "B",
                    "site": "pixiv",
                    "auth_kind": "oauth",
                    "cache_file": dir.join("missing-cache.sqlite3").to_string_lossy(),
                }),
                None,
            )
            .expect("oauth account");
        let editor = AccountEditorState {
            current_id: Some(oauth_id),
            ..AccountEditorState::default()
        };
        assert_eq!(
            activate_profile(&store, &vault, &editor),
            ActivateProfileOutcome::Warning(UiMessage::warning(
                "OAuth",
                "Connect OAuth first; this profile does not have an OAuth cache yet."
            ))
        );
        assert_eq!(
            activate_profile(&store, &vault, &AccountEditorState::default()),
            ActivateProfileOutcome::Ignored
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn activation_succeeds_with_a_stored_secret() {
        let (dir, store, vault, _backend) = setup("activate-ok");
        vault.set("account:ref", "secret").expect("vault");
        let account_id = store
            .save_account(
                &json!({
                    "name": "A",
                    "site": "danbooru",
                    "auth_kind": "api_key",
                    "secret_ref": "account:ref",
                }),
                None,
            )
            .expect("account");
        let editor = AccountEditorState {
            current_id: Some(account_id),
            ..AccountEditorState::default()
        };
        assert_eq!(
            activate_profile(&store, &vault, &editor),
            ActivateProfileOutcome::Activated { account_id }
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn forgetting_a_secret_removes_it_from_the_vault() {
        let (dir, store, vault, backend) = setup("forget");
        vault.set("account:ref", "secret").expect("vault");
        let account_id = store
            .save_account(
                &json!({
                    "name": "A",
                    "site": "danbooru",
                    "auth_kind": "username_password",
                    "secret_ref": "account:ref",
                }),
                None,
            )
            .expect("account");
        let mut editor = AccountEditorState {
            current_id: Some(account_id),
            current_ref: "account:ref".to_owned(),
            ..AccountEditorState::default()
        };
        let mut form = ProfileForm::default();
        assert_eq!(
            forget_secret(&store, &vault, &mut editor, &mut form, &mut yes),
            ForgetSecretOutcome::Removed
        );
        assert_eq!(vault.get("account:ref").expect("get"), None);
        assert_eq!(
            backend.deletes.lock().expect("deletes").clone(),
            ["account:ref"]
        );
        assert!(editor.current_ref.is_empty());
        let record = store
            .account(Some(account_id))
            .expect("account")
            .expect("row");
        assert_eq!(record["secret_ref"], "");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn forgetting_without_a_stored_reference_informs() {
        let (dir, store, vault, _backend) = setup("forget-none");
        let mut editor = AccountEditorState::default();
        let mut form = ProfileForm::default();
        assert_eq!(
            forget_secret(&store, &vault, &mut editor, &mut form, &mut yes),
            ForgetSecretOutcome::Information(UiMessage::information(
                "Stored credential",
                "This profile has no stored password or token."
            ))
        );
        editor.current_id = Some(1);
        assert!(matches!(
            forget_secret(&store, &vault, &mut editor, &mut form, &mut yes),
            ForgetSecretOutcome::Information(_)
        ));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn deleting_a_profile_cleans_vault_and_managed_cache() {
        let (dir, store, vault, _backend) = setup("delete");
        let cache_dir = dir.join("account-cache");
        std::fs::create_dir_all(&cache_dir).expect("cache dir");
        let cache_file = cache_dir.join("pixiv-test.sqlite3");
        std::fs::write(&cache_file, "cache").expect("cache");
        vault.set("account:ref", "secret").expect("vault");
        let account_id = store
            .save_account(
                &json!({
                    "name": "A",
                    "site": "pixiv",
                    "auth_kind": "oauth",
                    "secret_ref": "account:ref",
                    "cache_file": cache_file.to_string_lossy(),
                }),
                None,
            )
            .expect("account");
        let mut editor = AccountEditorState {
            current_id: Some(account_id),
            current_ref: "account:ref".to_owned(),
            current_cache: cache_file.to_string_lossy().into_owned(),
        };
        let mut form = ProfileForm {
            site: "danbooru".to_owned(),
            auth_kind: "api_key".to_owned(),
            password: "x".to_owned(),
            ..ProfileForm::default()
        };
        let mut active = Some(account_id);
        let outcome = delete_profile(
            &store,
            &vault,
            &mut editor,
            &mut form,
            &mut active,
            &cache_dir,
            &mut yes,
        );
        assert_eq!(
            outcome,
            DeleteProfileOutcome::Deleted {
                account_id,
                warnings: Vec::new()
            }
        );
        assert!(!cache_file.exists());
        assert_eq!(vault.get("account:ref").expect("get"), None);
        assert_eq!(active, None);
        assert_eq!(editor, AccountEditorState::default());
        assert_eq!(form.site, "pixiv");
        assert_eq!(form.auth_kind, "browser");
        assert!(store.list_accounts().expect("accounts").is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn deleting_outside_the_managed_cache_directory_keeps_the_file() {
        let (dir, store, vault, _backend) = setup("delete-outside");
        let cache_dir = dir.join("account-cache");
        std::fs::create_dir_all(&cache_dir).expect("cache dir");
        let outside = dir.join("elsewhere.sqlite3");
        std::fs::write(&outside, "cache").expect("cache");
        let account_id = store
            .save_account(
                &json!({"name": "A", "site": "pixiv", "auth_kind": "browser"}),
                None,
            )
            .expect("account");
        let mut editor = AccountEditorState {
            current_id: Some(account_id),
            current_cache: outside.to_string_lossy().into_owned(),
            ..AccountEditorState::default()
        };
        let mut form = ProfileForm::default();
        let mut active = None;
        let outcome = delete_profile(
            &store,
            &vault,
            &mut editor,
            &mut form,
            &mut active,
            &cache_dir,
            &mut yes,
        );
        assert!(matches!(outcome, DeleteProfileOutcome::Deleted { .. }));
        assert!(outside.exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn cancelling_delete_keeps_the_profile() {
        let (dir, store, vault, _backend) = setup("delete-cancel");
        let account_id = store
            .save_account(
                &json!({"name": "A", "site": "pixiv", "auth_kind": "browser"}),
                None,
            )
            .expect("account");
        let mut editor = AccountEditorState {
            current_id: Some(account_id),
            ..AccountEditorState::default()
        };
        let mut form = ProfileForm::default();
        let mut active = Some(account_id);
        assert_eq!(
            delete_profile(
                &store,
                &vault,
                &mut editor,
                &mut form,
                &mut active,
                &dir.join("account-cache"),
                &mut no,
            ),
            DeleteProfileOutcome::Ignored
        );
        assert_eq!(store.list_accounts().expect("accounts").len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn account_action_prepares_argv_and_output() {
        let dir = temp_dir("action");
        let record = json!({
            "site": "mastodon",
            "auth_kind": "oauth",
            "oauth_instance": "mastodon.social",
            "cache_file": dir.join("cache.sqlite3").to_string_lossy(),
        });
        let outcome = prepare_account_action("gallery-dl", None, &record, "oauth", &mut yes);
        let AccountActionOutcome::Ready(prepared) = outcome else {
            panic!("expected ready");
        };
        assert_eq!(prepared.label, "OAuth");
        assert_eq!(prepared.oauth_site, "mastodon");
        assert!(
            prepared
                .argv
                .contains(&"oauth:mastodon:mastodon.social".to_owned())
        );
        assert!(
            prepared
                .initial_output
                .starts_with("Starting gallery-dl OAuth.")
        );
        assert!(prepared.initial_output.contains("localhost:6414"));
        assert!(dir.join("cache.sqlite3").parent().expect("parent").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn account_action_requires_oauth_profile_and_confirmation() {
        let dir = temp_dir("action-branches");
        let record = json!({
            "site": "pixiv",
            "auth_kind": "browser",
            "cache_file": dir.join("cache.sqlite3").to_string_lossy(),
        });
        assert_eq!(
            prepare_account_action("gallery-dl", None, &record, "oauth", &mut yes),
            AccountActionOutcome::Warning(UiMessage::warning(
                "OAuth",
                "Choose OAuth as the login method and save the profile first."
            ))
        );
        assert_eq!(
            prepare_account_action("gallery-dl", None, &record, "clear_site", &mut no),
            AccountActionOutcome::Cancelled
        );
        let outcome = prepare_account_action("gallery-dl", None, &record, "clear_all", &mut yes);
        let AccountActionOutcome::Ready(prepared) = outcome else {
            panic!("expected ready");
        };
        assert_eq!(prepared.label, "Profile cache cleanup");
        assert!(
            prepared
                .initial_output
                .starts_with("Profile cache cleanup\u{2026}")
        );
        let missing = json!({"site": "pixiv", "auth_kind": "browser", "cache_file": ""});
        assert_eq!(
            prepare_account_action("gallery-dl", None, &missing, "status", &mut yes),
            AccountActionOutcome::Warning(UiMessage::warning(
                "Account action",
                "The account profile has no private cache path"
            ))
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn oauth_response_outcomes() {
        assert_eq!(
            submit_oauth_response("OAuth", "pixiv", true, "  "),
            OAuthResponseOutcome::Ignored
        );
        assert_eq!(
            submit_oauth_response("OAuth", "pixiv", false, "code"),
            OAuthResponseOutcome::Ignored
        );
        assert_eq!(
            submit_oauth_response("OAuth", "pixiv", true, " code "),
            OAuthResponseOutcome::WriteToStdin("code\n".to_owned())
        );
        assert_eq!(
            submit_oauth_response(
                "OAuth",
                "reddit",
                true,
                "http://localhost:6414/?state=abc&code=xyz"
            ),
            OAuthResponseOutcome::Callback("http://localhost:6414/?state=abc&code=xyz".to_owned())
        );
        assert!(matches!(
            submit_oauth_response("OAuth", "reddit", true, "not a url"),
            OAuthResponseOutcome::Message(_)
        ));
        assert_eq!(PIXIV_CODE_SENT, "Pixiv code sent to gallery-dl.\n");
        assert_eq!(
            LOCAL_CALLBACK_DELIVERED,
            "Local callback delivered to gallery-dl.\n"
        );
        assert!(
            LOCAL_CALLBACK_FAILED.contains("could not be delivered"),
            "{LOCAL_CALLBACK_FAILED}"
        );
    }

    #[test]
    fn clearing_the_form_matches_python_defaults() {
        let mut form = ProfileForm {
            name: "x".to_owned(),
            site: "danbooru".to_owned(),
            auth_kind: "api_key".to_owned(),
            browser: "edge".to_owned(),
            password: "p".to_owned(),
            ..ProfileForm::default()
        };
        form.clear();
        assert_eq!(
            form,
            ProfileForm {
                site: "pixiv".to_owned(),
                ..ProfileForm::default()
            }
        );
    }

    #[test]
    fn load_profile_round_trips_browser_and_oauth_records() {
        let record = json!({
            "id": 7,
            "name": "Pixiv edge",
            "site": "PIXIV",
            "auth_kind": "browser",
            "cookie_source": "edge/.twitter.com:Profile 2",
            "username": "",
            "secret_key": "",
            "secret_ref": "account:ref",
            "oauth_instance": "",
            "cache_file": "C:/cache/pixiv.sqlite3",
        });
        let mut editor = AccountEditorState::default();
        let mut form = ProfileForm::default();
        load_profile(&record, &mut editor, &mut form);
        assert_eq!(editor.current_id, Some(7));
        assert_eq!(editor.current_ref, "account:ref");
        assert_eq!(editor.current_cache, "C:/cache/pixiv.sqlite3");
        assert_eq!(form.site, "pixiv");
        assert_eq!(form.browser, "edge");
        assert_eq!(form.browser_profile, "Profile 2");
        assert_eq!(form.browser_domain, ".twitter.com");
        assert_eq!(form.secret_key, "api-key");
        assert_eq!(form.cache_file, "C:/cache/pixiv.sqlite3");

        let oauth = json!({
            "id": 8,
            "name": "Mastodon",
            "site": "mastodon",
            "auth_kind": "oauth",
            "oauth_instance": "mastodon.social",
        });
        load_profile(&oauth, &mut editor, &mut form);
        assert_eq!(editor.current_id, Some(8));
        assert_eq!(form.auth_kind, "oauth");
        assert_eq!(form.oauth_instance, "mastodon.social");
        assert_eq!(
            form.browser, "edge",
            "empty browser source keeps the current value"
        );
    }

    #[test]
    fn load_profile_falls_back_to_browser_for_unknown_auth_kind() {
        let record = json!({"id": 1, "auth_kind": "legacy-method", "site": "pixiv"});
        let mut editor = AccountEditorState::default();
        let mut form = ProfileForm::default();
        load_profile(&record, &mut editor, &mut form);
        assert_eq!(form.auth_kind, "browser");
    }

    #[test]
    fn account_rows_describe_each_auth_method() {
        let browser = account_row(
            &json!({"id": 3, "name": "B", "site": "pixiv", "auth_kind": "browser", "cookie_source": "edge"}),
            Some(3),
        );
        assert_eq!(
            browser,
            AccountRow {
                id: 3,
                active: true,
                name: "B".to_owned(),
                site: "pixiv".to_owned(),
                method: "Browser cookies".to_owned(),
                detail: "edge".to_owned(),
            }
        );
        let oauth = account_row(
            &json!({"id": 4, "auth_kind": "oauth", "oauth_instance": ""}),
            None,
        );
        assert_eq!(oauth.detail, "Browser authorization");
        assert!(!oauth.active);
        let password = account_row(
            &json!({"id": 5, "auth_kind": "username_password", "username": "alice"}),
            None,
        );
        assert_eq!(password.detail, "alice");
        assert_eq!(password.method, "Username + password");
        let stored = account_row(&json!({"id": 6, "auth_kind": "api_key"}), None);
        assert_eq!(stored.detail, "Stored securely");
    }
}
