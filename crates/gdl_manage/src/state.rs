//! Non-GUI management state from `_initialize_management_state` and the
//! non-widget part of `_start_management_services`.
//!
//! Qt fields (dialogs, timers, processes, tray icon) are intentionally absent;
//! they belong to the future GUI.

use std::path::{Path, PathBuf};

use gdl_store::FeatureStore;

use crate::secure_config::cleanup_stale_secure_configs;

/// Persistent controller fields that do not require a widget.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ManagementState {
    pub current_run_id: Option<i64>,
    pub run_config_path: Option<PathBuf>,
    pub active_account_profile_id: Option<i64>,
    pub clipboard_inbox_enabled: bool,
    pub clipboard_allowed_hosts: String,
    pub close_to_tray: bool,
    pub force_quit: bool,
    pub management_closed: bool,
    pub last_clipboard_text: String,
    /// Queue text temporarily replaced by a scheduler dispatch. The matching
    /// captured queue state is generic over the GUI's snapshot type and lives
    /// on the `SchedulerHost` implementation.
    pub scheduled_queue_restore: Option<String>,
}

/// Message shown when the inbox settings were saved.
pub const INBOX_SETTINGS_SAVED: &str = "Inbox settings saved";

/// Values edited by the clipboard-URLs tab (`persist`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InboxSettings {
    pub enabled: bool,
    pub allowed_hosts: String,
    pub close_to_tray: bool,
}

impl InboxSettings {
    pub fn from_state(state: &ManagementState) -> Self {
        Self {
            enabled: state.clipboard_inbox_enabled,
            allowed_hosts: state.clipboard_allowed_hosts.clone(),
            close_to_tray: state.close_to_tray,
        }
    }

    /// Apply the widget values back to the controller state.
    pub fn apply(&self, state: &mut ManagementState) {
        state.clipboard_inbox_enabled = self.enabled;
        state.clipboard_allowed_hosts = self.allowed_hosts.trim().to_owned();
        state.close_to_tray = self.close_to_tray;
    }
}

/// Message shown when the library database was recovered from corruption.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveredDatabaseNotice {
    pub log_line: String,
    pub title: String,
    pub message: String,
}

/// `_initialize_management_state`: migrate the legacy JSONL history once.
///
/// The Python method also constructs `FeatureStore`/`SecretVault`; the Rust
/// caller owns those and passes the store plus the legacy history path.
pub fn initialize_management_state(
    store: &FeatureStore,
    legacy_history: &Path,
) -> Result<ManagementState, String> {
    store
        .migrate_jsonl_history(legacy_history)
        .map_err(|error| error.to_string())?;
    Ok(ManagementState::default())
}

/// Build the log line and compact message for a recovered database.
pub fn recovered_database_notice(recovered: Option<&Path>) -> Option<RecoveredDatabaseNotice> {
    let path = recovered?;
    Some(RecoveredDatabaseNotice {
        log_line: format!(
            "[database] corrupt library database preserved as: {}",
            path.display()
        ),
        title: "Library database recovered".to_owned(),
        message: format!(
            "The library database was corrupt and could not be opened. \
             It was preserved for recovery and a clean database was created:\n{}",
            path.display()
        ),
    })
}

/// `_start_management_services` without timers, clipboard or tray widgets:
/// remove abandoned secure configs and report a recovered database.
pub fn start_management_services(
    store: &FeatureStore,
    runtime_dir: &Path,
) -> Option<RecoveredDatabaseNotice> {
    cleanup_stale_secure_configs(runtime_dir);
    recovered_database_notice(store.recovered_corrupt_path.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_dir(label: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("gdl-manage-state-{}-{label}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn initialization_migrates_legacy_history_once() {
        let dir = temp_dir("init");
        let db = dir.join("library.sqlite3");
        let store = FeatureStore::new(&db).expect("store");
        let history = dir.join("history.jsonl");
        std::fs::write(&history, "{\"url\":\"https://example.com/a\"}\nnot-json\n")
            .expect("history");
        let state = initialize_management_state(&store, &history).expect("initialize");
        assert_eq!(state, ManagementState::default());
        assert_eq!(store.list_history(10, "").expect("rows").len(), 1);
        // Second call is a no-op because migration is recorded.
        initialize_management_state(&store, &history).expect("second initialize");
        assert_eq!(store.list_history(10, "").expect("rows").len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn recovered_notice_matches_python_text() {
        assert_eq!(recovered_database_notice(None), None);
        let notice =
            recovered_database_notice(Some(Path::new("C:/db.corrupt.sqlite3"))).expect("notice");
        assert_eq!(
            notice.log_line,
            "[database] corrupt library database preserved as: C:/db.corrupt.sqlite3"
        );
        assert_eq!(notice.title, "Library database recovered");
        assert!(notice.message.contains("C:/db.corrupt.sqlite3"));
        assert!(
            notice
                .message
                .starts_with("The library database was corrupt")
        );
    }

    #[test]
    fn services_clean_abandoned_runtime_files() {
        let dir = temp_dir("services");
        let runtime = dir.join("runtime");
        std::fs::create_dir_all(&runtime).expect("runtime");
        let abandoned =
            runtime.join("secure-config-4294967290-0123456789abcdef0123456789abcdef.json");
        std::fs::write(&abandoned, "{}").expect("write");
        let db = dir.join("library.sqlite3");
        let store = FeatureStore::new(&db).expect("store");
        assert_eq!(start_management_services(&store, &runtime), None);
        assert!(!abandoned.exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn inbox_settings_round_trip_through_state() {
        let mut state = ManagementState::default();
        let settings = InboxSettings {
            enabled: true,
            allowed_hosts: "  pixiv.net, x.com ".to_owned(),
            close_to_tray: true,
        };
        settings.apply(&mut state);
        assert!(state.clipboard_inbox_enabled);
        assert_eq!(state.clipboard_allowed_hosts, "pixiv.net, x.com");
        assert!(state.close_to_tray);
        assert_eq!(
            InboxSettings::from_state(&state),
            InboxSettings {
                allowed_hosts: "pixiv.net, x.com".to_owned(),
                ..settings
            }
        );
        assert_eq!(INBOX_SETTINGS_SAVED, "Inbox settings saved");
    }
}
