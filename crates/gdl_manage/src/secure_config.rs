//! Short-lived merged credential configs for account profiles.
//!
//! Ported from `prepare_active_account_config`, `cleanup_run_account_config`
//! and `_cleanup_stale_secure_configs` in `management.py`. Files are written
//! atomically with owner-only permissions and removed after the run.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use gdl_core::{
    TextEncoding, atomic_write_text_with, is_sensitive_option_key, process_is_running,
    read_text_safely, safe_expand_path,
};
use gdl_store::{FeatureStore, SecretVault};
use serde_json::{Map, Value, json};

use crate::helpers::unique_hex_token;
use crate::python_compat::{python_text, python_text_or_empty};

/// Owner of the temporary run config and the account-profile merge logic.
pub struct SecureConfigManager<'a> {
    store: &'a FeatureStore,
    vault: &'a SecretVault,
    runtime_dir: PathBuf,
    config_path: Option<String>,
    active_account_profile_id: Option<i64>,
    run_config_path: Option<PathBuf>,
}

impl<'a> SecureConfigManager<'a> {
    pub fn new(
        store: &'a FeatureStore,
        vault: &'a SecretVault,
        runtime_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            store,
            vault,
            runtime_dir: runtime_dir.into(),
            config_path: None,
            active_account_profile_id: None,
            run_config_path: None,
        }
    }

    pub fn with_config_path(mut self, config_path: Option<String>) -> Self {
        self.config_path = config_path;
        self
    }

    pub fn with_active_account_profile_id(mut self, account_id: Option<i64>) -> Self {
        self.active_account_profile_id = account_id;
        self
    }

    pub fn set_config_path(&mut self, config_path: Option<String>) {
        self.config_path = config_path;
    }

    pub fn set_active_account_profile_id(&mut self, account_id: Option<i64>) {
        self.active_account_profile_id = account_id;
    }

    pub fn run_config_path(&self) -> Option<&Path> {
        self.run_config_path.as_deref()
    }

    /// `prepare_active_account_config`: create a short-lived merged config for
    /// the selected account profile (or return `None` when none is selected).
    pub fn prepare_active_account_config(
        &mut self,
        account_profile_id: Option<i64>,
        use_active_default: bool,
        for_preview: bool,
    ) -> Result<Option<PathBuf>, String> {
        if !for_preview {
            self.cleanup_run_account_config();
        }
        let selected_account_id = if use_active_default {
            self.active_account_profile_id
        } else {
            account_profile_id
        };
        let profile = self
            .store
            .account(selected_account_id)
            .map_err(|error| error.to_string())?;
        if let Some(id) = selected_account_id.filter(|id| *id != 0)
            && profile.is_none()
        {
            return Err(format!(
                "The selected account profile no longer exists: {id}"
            ));
        }
        let Some(profile) = profile else {
            return Ok(None);
        };
        let mut base: Map<String, Value> = Map::new();
        if let Some(config_path) = self.config_path.as_deref().filter(|path| !path.is_empty()) {
            let active_config = safe_expand_path(config_path);
            let raw = read_text_safely(&active_config).map_err(|error| {
                format!("Active config cannot be merged with the account profile: {error}")
            })?;
            base = gdl_config::parse_config_json(&raw).map_err(|error| {
                format!("Active config cannot be merged with the account profile: {error}")
            })?;
        }
        let site = python_text_or_empty(profile.get("site").unwrap_or(&Value::Null))
            .trim()
            .to_lowercase();
        let extractor_entry = base
            .entry("extractor".to_owned())
            .or_insert_with(|| json!({}));
        if !extractor_entry.is_object() {
            return Err("The active config extractor section must be a JSON object".to_owned());
        }
        {
            let extractor = base
                .get_mut("extractor")
                .and_then(Value::as_object_mut)
                .ok_or_else(|| {
                    "The active config extractor section must be a JSON object".to_owned()
                })?;
            let site_entry = extractor.entry(site.clone()).or_insert_with(|| json!({}));
            if !site_entry.is_object() {
                return Err(format!("Config extractor.{site} must be a JSON object"));
            }
        }
        let auth_kind = {
            let text = python_text_or_empty(profile.get("auth_kind").unwrap_or(&Value::Null));
            if text.is_empty() {
                "browser".to_owned()
            } else {
                text
            }
        };
        let cache_file = python_text_or_empty(profile.get("cache_file").unwrap_or(&Value::Null))
            .trim()
            .to_owned();
        if !cache_file.is_empty() {
            let cache_entry = base.entry("cache".to_owned()).or_insert_with(|| json!({}));
            if !cache_entry.is_object() {
                return Err("The active config cache section must be a JSON object".to_owned());
            }
            if let Some(cache) = cache_entry.as_object_mut() {
                cache.insert("file".to_owned(), Value::String(cache_file));
            }
        } else if auth_kind == "oauth" {
            return Err("The selected OAuth profile has no private cache path".to_owned());
        }
        let mut auth_keys: BTreeSet<String> = gdl_core::MANAGED_AUTH_KEYS
            .iter()
            .map(|key| (*key).to_owned())
            .collect();
        let secret_key = {
            let text = python_text_or_empty(profile.get("secret_key").unwrap_or(&Value::Null));
            if text.is_empty() {
                "api-key".to_owned()
            } else {
                text
            }
        };
        auth_keys.insert(secret_key.clone());
        // OAuth application keys identify the client and its cache namespace;
        // removing them prevents Flickr (and custom OAuth clients) from using
        // the tokens issued during Connect OAuth. Only clear user credentials.
        let application_keys: BTreeSet<&str> = if auth_kind == "oauth" {
            ["api-key", "api-secret", "client-id", "client-secret"]
                .into_iter()
                .collect()
        } else {
            BTreeSet::new()
        };
        {
            let site_config = base
                .get_mut("extractor")
                .and_then(Value::as_object_mut)
                .and_then(|extractor| extractor.get_mut(&site))
                .and_then(Value::as_object_mut)
                .ok_or_else(|| format!("Config extractor.{site} must be a JSON object"))?;
            let keys: Vec<String> = site_config.keys().cloned().collect();
            for key in keys {
                if !application_keys.contains(key.as_str())
                    && (auth_keys.contains(&key) || is_sensitive_option_key(&key))
                {
                    site_config.remove(&key);
                }
            }
            match auth_kind.as_str() {
                "browser" => {
                    let source = {
                        let text = python_text_or_empty(
                            profile.get("cookie_source").unwrap_or(&Value::Null),
                        );
                        if text.is_empty() {
                            "chrome".to_owned()
                        } else {
                            text
                        }
                    };
                    site_config.insert("cookies".to_owned(), json!([source]));
                }
                "cookies_file" => {
                    let source =
                        python_text_or_empty(profile.get("cookie_source").unwrap_or(&Value::Null));
                    if source.is_empty() {
                        return Err("The selected cookies.txt profile has no file path".to_owned());
                    }
                    let cookie_path = safe_expand_path(&source);
                    if !cookie_path.is_file() {
                        return Err(format!(
                            "The selected cookies.txt file does not exist: {}",
                            cookie_path.display()
                        ));
                    }
                    site_config.insert(
                        "cookies".to_owned(),
                        Value::String(cookie_path.to_string_lossy().into_owned()),
                    );
                }
                "oauth" => {
                    // OAuth tokens and sessions are resolved from this
                    // profile's isolated gallery-dl cache. They are never
                    // copied into config.
                }
                _ => {
                    let secret_ref = python_text(profile.get("secret_ref").unwrap_or(&Value::Null));
                    let secret = self
                        .vault
                        .get(&secret_ref)
                        .map_err(|error| error.to_string())?
                        .filter(|value| !value.is_empty());
                    let Some(secret) = secret else {
                        return Err("The selected account secret is unavailable".to_owned());
                    };
                    let username = python_text(profile.get("username").unwrap_or(&Value::Null));
                    if auth_kind == "username_password" {
                        site_config.insert("username".to_owned(), Value::String(username));
                        site_config.insert("password".to_owned(), Value::String(secret));
                    } else if auth_kind == "api_key" {
                        if !username.is_empty() {
                            site_config.insert("username".to_owned(), Value::String(username));
                        }
                        site_config.insert(secret_key, Value::String(secret));
                    } else {
                        return Err(format!(
                            "Unsupported account authentication method: {auth_kind}"
                        ));
                    }
                }
            }
        }
        std::fs::create_dir_all(&self.runtime_dir).map_err(|error| error.to_string())?;
        let path = self.runtime_dir.join(format!(
            "secure-config-{}-{}.json",
            std::process::id(),
            unique_hex_token()
        ));
        let text = serde_json::to_string_pretty(&Value::Object(base))
            .map_err(|error| error.to_string())?;
        atomic_write_text_with(&path, &text, TextEncoding::Utf8, None, Some(0o600))
            .map_err(|error| error.to_string())?;
        if !for_preview {
            self.run_config_path = Some(path.clone());
        }
        Ok(Some(path))
    }

    /// Remove the temporary config created for the current run.
    pub fn cleanup_run_account_config(&mut self) {
        if let Some(path) = self.run_config_path.take() {
            let _ = std::fs::remove_file(path);
        }
    }

    /// Remove abandoned temporary configs whose owner process is gone.
    pub fn cleanup_stale_secure_configs(&self) {
        cleanup_stale_secure_configs(&self.runtime_dir);
    }
}

/// Owner pid encoded in `secure-config-<pid>-<32 hex>.json`, if any.
fn stale_config_owner(name: &str) -> Option<u32> {
    let middle = name.strip_prefix("secure-config-")?.strip_suffix(".json")?;
    let (pid_text, token) = middle.split_once('-')?;
    if pid_text.is_empty() || !pid_text.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    if token.len() != 32
        || !token
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
    {
        return None;
    }
    pid_text.parse::<u32>().ok()
}

/// `_cleanup_stale_secure_configs` for an explicit runtime directory.
pub fn cleanup_stale_secure_configs(runtime_dir: &Path) {
    if !runtime_dir.exists() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(runtime_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !name.starts_with("secure-config-") || !name.ends_with(".json") {
            continue;
        }
        if let Some(pid) = stale_config_owner(name)
            && process_is_running(pid)
        {
            continue;
        }
        let _ = std::fs::remove_file(&path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gdl_store::secure_vault::KeyringBackend;
    use std::collections::HashMap;
    use std::sync::Mutex;

    #[derive(Default)]
    struct FakeKeyring(Mutex<HashMap<String, String>>);

    impl KeyringBackend for FakeKeyring {
        fn get(&self, reference: &str) -> Result<Option<String>, String> {
            Ok(self
                .0
                .lock()
                .map_err(|error| error.to_string())?
                .get(reference)
                .cloned())
        }
        fn set(&self, reference: &str, secret: &str) -> Result<(), String> {
            self.0
                .lock()
                .map_err(|error| error.to_string())?
                .insert(reference.to_owned(), secret.to_owned());
            Ok(())
        }
        fn delete(&self, reference: &str) -> Result<(), String> {
            self.0
                .lock()
                .map_err(|error| error.to_string())?
                .remove(reference);
            Ok(())
        }
    }

    fn temp_dir(label: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("gdl-manage-secure-{}-{label}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn setup(label: &str) -> (PathBuf, FeatureStore, SecretVault) {
        let dir = temp_dir(label);
        let store = FeatureStore::new(dir.join("library.sqlite3")).expect("store");
        let vault = SecretVault::with_backend(
            dir.join("vault.json"),
            Some(Box::new(FakeKeyring::default())),
        );
        (dir, store, vault)
    }

    #[test]
    fn missing_explicit_account_profile_blocks_config_creation() {
        let (dir, store, vault) = setup("missing");
        let mut manager = SecureConfigManager::new(&store, &vault, dir.join("runtime"))
            .with_active_account_profile_id(Some(99));
        let error = manager
            .prepare_active_account_config(Some(7), false, false)
            .expect_err("missing profile");
        assert_eq!(error, "The selected account profile no longer exists: 7");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn no_profile_returns_none_and_does_not_touch_runtime() {
        let (dir, store, vault) = setup("none");
        let mut manager = SecureConfigManager::new(&store, &vault, dir.join("runtime"));
        assert_eq!(
            manager
                .prepare_active_account_config(None, true, false)
                .expect("none"),
            None
        );
        assert!(!dir.join("runtime").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn profile_run_rejects_a_missing_config_path() {
        let (dir, store, vault) = setup("missing-config");
        let id = store
            .save_account(&json!({"name": "Profile", "site": "pixiv"}), None)
            .expect("save profile");
        let runtime = dir.join("runtime");
        let mut manager = SecureConfigManager::new(&store, &vault, runtime.clone());
        manager.set_config_path(Some(dir.join("gone.conf").to_string_lossy().into_owned()));
        let error = manager
            .prepare_active_account_config(Some(id), false, false)
            .expect_err("missing configured file");
        assert!(error.contains("Active config cannot be merged"));
        assert!(!runtime.exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn account_profile_replaces_stale_auth_but_preserves_site_options() {
        let (dir, store, vault) = setup("merge");
        let config_path = dir.join("gallery-dl.conf");
        std::fs::write(
            &config_path,
            serde_json::to_string(&json!({
                "extractor": {
                    "pixiv": {
                        "cookies": ["firefox"],
                        "username": "stale-user",
                        "password": "stale-password",
                        "access-token": "stale-token",
                        "oauth-token": "stale-custom-token",
                        "parent-session": true,
                        "username-display": "public-label",
                        "custom-option": "keep-me",
                    }
                }
            }))
            .expect("config json"),
        )
        .expect("config");
        let account_id = store
            .save_account(
                &json!({"name": "A", "site": "pixiv", "auth_kind": "browser", "cookie_source": "edge"}),
                None,
            )
            .expect("account");
        let mut manager = SecureConfigManager::new(&store, &vault, dir.join("runtime"))
            .with_config_path(Some(config_path.to_string_lossy().into_owned()))
            .with_active_account_profile_id(Some(account_id));
        let path = manager
            .prepare_active_account_config(None, true, false)
            .expect("prepare")
            .expect("path");
        assert_eq!(manager.run_config_path(), Some(path.as_path()));
        let merged: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("read")).expect("json");
        let site = &merged["extractor"]["pixiv"];
        assert_eq!(site["cookies"], json!(["edge"]));
        assert_eq!(site["custom-option"], "keep-me");
        assert_eq!(site["parent-session"], json!(true));
        assert_eq!(site["username-display"], "public-label");
        assert!(site.get("username").is_none());
        assert!(site.get("password").is_none());
        assert!(site.get("access-token").is_none());
        assert!(site.get("oauth-token").is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn oauth_profile_uses_its_private_cache_without_reading_secret_vault() {
        let (dir, store, vault) = setup("oauth");
        let cache_file = dir.join("accounts").join("pixiv.sqlite3");
        let account_id = store
            .save_account(
                &json!({
                    "name": "Pixiv OAuth",
                    "site": "pixiv",
                    "auth_kind": "oauth",
                    "cache_file": cache_file.to_string_lossy(),
                }),
                None,
            )
            .expect("account");
        let mut manager = SecureConfigManager::new(&store, &vault, dir.join("runtime"))
            .with_active_account_profile_id(Some(account_id));
        let path = manager
            .prepare_active_account_config(None, true, false)
            .expect("prepare")
            .expect("path");
        let merged: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("read")).expect("json");
        assert_eq!(
            merged["cache"]["file"],
            cache_file.to_string_lossy().as_ref()
        );
        assert_eq!(merged["extractor"]["pixiv"], json!({}));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn oauth_profile_without_cache_is_rejected() {
        let (dir, store, vault) = setup("oauth-cache");
        let account_id = store
            .save_account(
                &json!({"name": "A", "site": "pixiv", "auth_kind": "oauth"}),
                None,
            )
            .expect("account");
        let mut manager = SecureConfigManager::new(&store, &vault, dir.join("runtime"))
            .with_active_account_profile_id(Some(account_id));
        assert_eq!(
            manager.prepare_active_account_config(None, true, false),
            Err("The selected OAuth profile has no private cache path".to_owned())
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn username_password_secret_comes_from_the_vault() {
        let (dir, store, vault) = setup("secret");
        vault
            .set("account:ref", "vault-password")
            .expect("vault set");
        let account_id = store
            .save_account(
                &json!({
                    "name": "Danbooru",
                    "site": "danbooru",
                    "auth_kind": "username_password",
                    "username": "alice",
                    "secret_ref": "account:ref",
                }),
                None,
            )
            .expect("account");
        let mut manager = SecureConfigManager::new(&store, &vault, dir.join("runtime"))
            .with_active_account_profile_id(Some(account_id));
        let path = manager
            .prepare_active_account_config(None, true, false)
            .expect("prepare")
            .expect("path");
        let merged: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("read")).expect("json");
        assert_eq!(merged["extractor"]["danbooru"]["username"], "alice");
        assert_eq!(
            merged["extractor"]["danbooru"]["password"],
            "vault-password"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn missing_secret_and_missing_cookie_file_are_reported() {
        let (dir, store, vault) = setup("errors");
        let account_id = store
            .save_account(
                &json!({
                    "name": "Danbooru",
                    "site": "danbooru",
                    "auth_kind": "username_password",
                    "username": "alice",
                    "secret_ref": "account:missing",
                }),
                None,
            )
            .expect("account");
        let mut manager = SecureConfigManager::new(&store, &vault, dir.join("runtime"))
            .with_active_account_profile_id(Some(account_id));
        assert_eq!(
            manager.prepare_active_account_config(None, true, false),
            Err("The selected account secret is unavailable".to_owned())
        );

        let cookies_id = store
            .save_account(
                &json!({
                    "name": "Cookies",
                    "site": "pixiv",
                    "auth_kind": "cookies_file",
                    "cookie_source": dir.join("missing.txt").to_string_lossy(),
                }),
                None,
            )
            .expect("cookies account");
        manager.set_active_account_profile_id(Some(cookies_id));
        let error = manager
            .prepare_active_account_config(None, true, false)
            .expect_err("missing cookies");
        assert!(
            error.starts_with("The selected cookies.txt file does not exist:"),
            "{error}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn invalid_active_config_sections_are_rejected() {
        let (dir, store, vault) = setup("config-errors");
        let account_id = store
            .save_account(
                &json!({
                    "name": "A",
                    "site": "pixiv",
                    "auth_kind": "browser",
                    "cache_file": dir.join("cache.sqlite3").to_string_lossy(),
                }),
                None,
            )
            .expect("account");
        let config_path = dir.join("gallery-dl.conf");
        std::fs::write(&config_path, "[1, 2]").expect("write");
        let mut manager = SecureConfigManager::new(&store, &vault, dir.join("runtime"))
            .with_config_path(Some(config_path.to_string_lossy().into_owned()))
            .with_active_account_profile_id(Some(account_id));
        assert_eq!(
            manager.prepare_active_account_config(None, true, false),
            Err("Active config cannot be merged with the account profile: Config root must be a JSON object.".to_owned())
        );
        std::fs::write(&config_path, r#"{"extractor":{"pixiv":{}},"extractor":{}}"#)
            .expect("write duplicate keys");
        let error = manager
            .prepare_active_account_config(None, true, false)
            .expect_err("duplicate config keys");
        assert!(error.contains("Duplicate settings keys"), "{error}");
        assert!(!dir.join("runtime").exists());
        std::fs::write(&config_path, "{\"extractor\": 5}").expect("write");
        assert_eq!(
            manager.prepare_active_account_config(None, true, false),
            Err("The active config extractor section must be a JSON object".to_owned())
        );
        std::fs::write(&config_path, "{\"extractor\": {\"pixiv\": 5}}").expect("write");
        assert_eq!(
            manager.prepare_active_account_config(None, true, false),
            Err("Config extractor.pixiv must be a JSON object".to_owned())
        );
        std::fs::write(&config_path, "{\"cache\": 5}").expect("write");
        assert_eq!(
            manager.prepare_active_account_config(None, true, false),
            Err("The active config cache section must be a JSON object".to_owned())
        );
        std::fs::write(&config_path, "not-json").expect("write");
        let error = manager
            .prepare_active_account_config(None, true, false)
            .expect_err("bad json");
        assert!(
            error.starts_with("Active config cannot be merged with the account profile:"),
            "{error}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn preview_config_is_not_tracked_for_cleanup() {
        let (dir, store, vault) = setup("preview");
        let account_id = store
            .save_account(
                &json!({"name": "A", "site": "pixiv", "auth_kind": "browser"}),
                None,
            )
            .expect("account");
        let mut manager = SecureConfigManager::new(&store, &vault, dir.join("runtime"))
            .with_active_account_profile_id(Some(account_id));
        let path = manager
            .prepare_active_account_config(None, true, true)
            .expect("prepare")
            .expect("path");
        assert!(path.is_file());
        assert_eq!(manager.run_config_path(), None);
        manager.cleanup_run_account_config();
        assert!(path.is_file(), "preview config is left to the caller");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn cleanup_removes_the_tracked_run_config() {
        let (dir, store, vault) = setup("cleanup");
        let account_id = store
            .save_account(
                &json!({"name": "A", "site": "pixiv", "auth_kind": "browser"}),
                None,
            )
            .expect("account");
        let mut manager = SecureConfigManager::new(&store, &vault, dir.join("runtime"))
            .with_active_account_profile_id(Some(account_id));
        let path = manager
            .prepare_active_account_config(None, true, false)
            .expect("prepare")
            .expect("path");
        assert!(path.is_file());
        manager.cleanup_run_account_config();
        assert!(!path.exists());
        assert_eq!(manager.run_config_path(), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn stale_configs_of_dead_processes_are_removed() {
        let dir = temp_dir("stale");
        let live = dir.join(format!(
            "secure-config-{}-0123456789abcdef0123456789abcdef.json",
            std::process::id()
        ));
        let dead = dir.join("secure-config-4294967290-0123456789abcdef0123456789abcdef.json");
        let unrelated = dir.join("notes.json");
        let malformed = dir.join("secure-config-nope.json");
        for path in [&live, &dead, &unrelated, &malformed] {
            std::fs::write(path, "{}").expect("write");
        }
        cleanup_stale_secure_configs(&dir);
        assert!(live.exists(), "live owner must be kept");
        assert!(!dead.exists(), "dead owner must be removed");
        assert!(unrelated.exists());
        assert!(
            !malformed.exists(),
            "matching prefix/suffix is removed when the name is malformed"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn owner_parser_matches_the_python_regex() {
        assert_eq!(
            stale_config_owner("secure-config-42-0123456789abcdef0123456789abcdef.json"),
            Some(42)
        );
        assert_eq!(
            stale_config_owner("secure-config-42-0123456789ABCDEF0123456789abcdef.json"),
            None
        );
        assert_eq!(
            stale_config_owner("secure-config-42-0123456789abcdef0123456789abcde.json"),
            None
        );
        assert_eq!(stale_config_owner("secure-config-42.json"), None);
        assert_eq!(
            stale_config_owner("other-42-0123456789abcdef0123456789abcdef.json"),
            None
        );
    }
}
