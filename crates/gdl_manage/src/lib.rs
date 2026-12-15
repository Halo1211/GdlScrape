//! Non-GUI port of `gallery_dl_app/management.py` (archive library,
//! automation, secure profiles, options and runtime services).
//!
//! Qt is not used. Dialogs become outcome enums and callback traits
//! ([`RecoveryUi`], [`SchedulerHost`], confirm closures), SQLite access goes
//! through [`gdl_store::FeatureStore`], secrets through
//! [`gdl_store::SecretVault`], and scheduling math through
//! `gdl_logic::next_schedule_time`. Blocking process starts and network
//! requests stay with the GUI/worker crates; this crate only prepares argv and
//! text.
//!
//! # Checklist: Python (`management.py`) -> Rust
//!
//! Module level:
//!
//! | Python | Rust | Status |
//! | --- | --- | --- |
//! | `SECURE_RUNTIME_DIR` | `paths::secure_runtime_dir` | ✅ |
//! | `MANAGED_VENV_DIR` | `paths::managed_venv_dir` | ✅ |
//! | `ACCOUNT_CACHE_DIR` | `paths::account_cache_dir` | ✅ |
//! | `OAUTH_SITES` | `helpers::OAUTH_SITES` | ✅ |
//! | `USERNAME_PASSWORD_SITES` | `helpers::USERNAME_PASSWORD_SITES` | ✅ |
//! | `ACCOUNT_AUTH_LABELS` | `helpers::ACCOUNT_AUTH_LABELS` / `account_auth_label` | ✅ |
//! | `installed_extractor_categories` | `helpers::installed_extractor_categories` | ✅ (the gallery-dl import is a caller-provided catalog) |
//! | `account_site_error` | `helpers::account_site_error` | ✅ (`difflib` port) |
//! | `browser_cookie_source` | `helpers::browser_cookie_source` | ✅ |
//! | `split_browser_cookie_source` | `helpers::split_browser_cookie_source` | ✅ |
//! | `default_account_cache_path` | `helpers::default_account_cache_path` / `..._in` | ✅ |
//! | `oauth_target` | `helpers::oauth_target` | ✅ |
//! | `account_action_argv` | `helpers::account_action_argv` | ✅ |
//! | `normalize_clipboard_url_candidate` | `helpers::normalize_clipboard_url_candidate` | ✅ |
//! | `interrupted_recovery_commands` | `helpers::interrupted_recovery_commands` | ✅ |
//! | `library_records_to_database_text` | `helpers::library_records_to_database_text` | ✅ |
//! | `common_account_profile_id` | `helpers::common_account_profile_id` | ✅ |
//! | `format_schedule_timestamp` | `helpers::format_schedule_timestamp` | ✅ |
//! | `redact_oauth_output` (re-export from core) | `gdl_core::redact_oauth_output` (re-exported) | ✅ |
//!
//! `ManagementMixin`:
//!
//! | Python | Rust | Status |
//! | --- | --- | --- |
//! | `_initialize_management_state` | `state::initialize_management_state` + `ManagementState` | ✅ (Qt fields skipped) |
//! | `_start_management_services` | `state::start_management_services` | ✅ (QTimer/clipboard/tray: GUI, nanti) |
//! | `_offer_crash_recovery` | `recovery::offer_crash_recovery` (`RecoveryStore`, `RecoveryUi`) | ✅ |
//! | `_ensure_persistent_tray` | — | GUI, nanti |
//! | `_restore_from_tray` | — | GUI, nanti |
//! | `_quit_from_tray` | `ManagementState::force_quit` | ✅ (flag only; `close()` is GUI) |
//! | `_on_clipboard_changed` | `clipboard::ClipboardInbox::poll` | ✅ (clipboard read/status bar: GUI, nanti) |
//! | `_restore_queue_after_scheduled_run` | `scheduler::restore_queue_after_scheduled_run` | ✅ (queue snapshot adapter; queue side also in `gdl_queue`) |
//! | `_poll_schedules` | `scheduler::poll_schedules` (`SchedulerHost`, `ScheduleStore`) | ✅ |
//! | `prepare_active_account_config` | `secure_config::SecureConfigManager::prepare_active_account_config` | ✅ |
//! | `cleanup_run_account_config` | `SecureConfigManager::cleanup_run_account_config` | ✅ |
//! | `_cleanup_stale_secure_configs` | `secure_config::cleanup_stale_secure_configs` | ✅ |
//! | `open_queue_options` | — | GUI, nanti |
//! | `open_management_center` | — | GUI, nanti |
//! | `_table` | — | GUI, nanti |
//! | `_build_library_tab` | helpers above | GUI, nanti (pure logic ported) |
//! | `_build_scheduler_tab` | `scheduler::ScheduleForm`, `prepare_schedule_commands`, `ScheduleStore` | GUI, nanti (save/delete use `gdl_store` + `next_schedule_time`) |
//! | `_build_scheduler_tab.refresh` | `gdl_store::FeatureStore::list_schedules` | ✅ (table painting: GUI, nanti) |
//! | `_build_scheduler_tab.clear_form` | `ScheduleForm::clear` | ✅ (widget updates: GUI, nanti) |
//! | `_build_scheduler_tab.load_selected` | `ScheduleForm::from_record` | ✅ (widget updates: GUI, nanti) |
//! | `_build_scheduler_tab.save` | `prepare_schedule_commands` + `ScheduleForm::to_values` + `FeatureStore::save_schedule` | ✅ (credential QMessageBox: GUI, nanti) |
//! | `_build_scheduler_tab.delete` | `gdl_store::FeatureStore::delete_schedules` | ✅ (GUI wiring nanti) |
//! | `_build_inbox_tab` | `InboxSettings` + `ManagementState` inbox fields | GUI, nanti (`persist` state update ported) |
//! | `_build_accounts_tab` | `accounts::*` | GUI, nanti (profile logic ported) |
//! | `_build_options_tab` | `options::*` + `gdl_logic` | GUI, nanti (apply logic ported) |
//! | `_managed_python` | `paths::managed_python` | ✅ |
//! | `_managed_gallery_dl` | `paths::managed_gallery_dl` | ✅ |
//! | `_build_application_tab` | `gdl_app` application tools (other crate) | GUI, nanti |
//! | `_build_runtime_tab` | `paths::*` | GUI, nanti (process installation orchestration) |
//! | `_build_runtime_tab.runtime_message` / `append_output` / `start_install` / `runtime_error` / `finish_stage` / `activate_managed` | `paths::managed_python` / `managed_gallery_dl` | GUI, nanti (QProcess orchestration) |
//!
//! Account editor closures (`_build_accounts_tab`):
//!
//! | Python | Rust | Status |
//! | --- | --- | --- |
//! | `refresh` (table painting) | `accounts::account_row` (`AccountRow`) | ✅ (QTableWidgetItem painting: GUI, nanti) |
//! | `read_account` | `accounts::activate_profile`/`forget_secret`/`delete_profile` error paths | ✅ |
//! | `load_selected` | `accounts::load_profile` | ✅ (widget updates: GUI, nanti) |
//! | `save` | `accounts::save_profile` | ✅ |
//! | `activate` | `accounts::activate_profile` | ✅ |
//! | `forget_secret` | `accounts::forget_secret` | ✅ |
//! | `delete` | `accounts::delete_profile` | ✅ |
//! | `run_account_action` | `accounts::prepare_account_action` | ✅ (QProcess start: GUI, nanti) |
//! | `submit_oauth_response` | `accounts::submit_oauth_response` | ✅ (network GET: GUI, nanti) |
//! | `selected_site` / `select_site` / `populate_sites` / `update_method` / `site_changed` / `use_new_cache` / `browse_cookie` | `ProfileForm::clear` for the form defaults | GUI, nanti |
//! | `append_process_output` / `read_process_output` / `process_finished` / `process_error` | `accounts::OAuthResponseOutcome` message channel + output constants | GUI, nanti |
//! | `clear_form` | `ProfileForm::clear` / `AccountEditorState::clear` | ✅ (widget updates: GUI, nanti) |
//!
//! Library tab closures (`_build_library_tab`):
//!
//! | Python | Rust | Status |
//! | --- | --- | --- |
//! | `refresh` / `selected_ids` (table) | `gdl_store::FeatureStore::list_library` | ✅ (table painting: GUI, nanti) |
//! | `import_queue` | `helpers::library_entries_from_jobs` + `library_credentials_warning` | ✅ (dialog/table refresh: GUI, nanti) |
//! | `queue_rows` | `helpers::library_queue_text` + `common_account_profile_id` | ✅ (editor/table updates: GUI, nanti) |
//! | `delete_rows` | `gdl_store::FeatureStore::delete_library_entries` | ✅ (GUI wiring nanti) |
//!
//! Options tab closures:
//!
//! | Python | Rust | Status |
//! | --- | --- | --- |
//! | `apply_option` validation | `options::option_arguments` | ✅ |
//! | `apply_queue_arguments` | `options::apply_queue_arguments` | ✅ |
//! | `build` / `apply_expression` | `gdl_logic::build_filter_expression` + `options::filter_arguments` | ✅ (preview/clipboard: GUI, nanti) |
//! | `catalog_finished` / `refresh_catalog` | `gdl_logic::parse_help_options` | ✅ (QProcess probe: GUI, nanti) |
//!
//! Scheduler details:
//!
//! | Python | Rust | Status |
//! | --- | --- | --- |
//! | pending advance retry loop | `poll_schedules` | ✅ |
//! | due/advance/defer/enable | `ScheduleStore` impl for `FeatureStore` | ✅ |
//! | `next_schedule_time` | `gdl_logic::next_schedule_time` | ✅ |
//! | queue capture/restore | `SchedulerHost::capture_queue_state`/`restore_queue_state` | ✅ (adapter; `gdl_queue::QueueSnapshot` is the GUI-side type) |
//!
//! Tests from `tests/test_management.py`:
//!
//! | Python test class | Rust |
//! | --- | --- |
//! | `FeatureStoreTests` | `gdl_store` (different crate; not duplicated here) |
//! | `AccountManagementHelperTests` | `gdl_manage::helpers` / `gdl_core` tests |
//! | `AccountManagementUiTests` | `gdl_manage::accounts` (logic-level replacement of widgets) |
//! | `CrashRecoveryTests` | `gdl_manage::recovery` |
//! | `SchedulerDispatchTests` | `gdl_manage::scheduler` / `secure_config` |
//! | `ClipboardInboxTests` | `gdl_manage::clipboard` |
//! | `FeatureLogicTests` (management-specific cases) | `gdl_manage::helpers` (others live in `gdl_logic`) |
//!
//! Known representation differences:
//!
//! - `installed_extractor_categories` cannot import the gallery-dl Python
//!   package; the caller passes the installed extractor categories.
//! - The temporary secure config is serialized by `serde_json`, whose object
//!   keys are ordered differently from Python's insertion-ordered `json.dumps`.
//!   Values are identical.
//! - `format_schedule_timestamp` uses `chrono`; on Windows Python's
//!   `datetime.fromtimestamp` rejects negative timestamps, while `chrono`
//!   formats them.
//! - When generating a profile name, an unknown auth kind falls back to its
//!   own text instead of raising `KeyError` like `ACCOUNT_AUTH_LABELS[kind]`.
//! - Tag/notes whitespace collapsing uses Rust's Unicode `split_whitespace`,
//!   which matches Python's argument-less `str.split()` for ordinary text.

pub mod accounts;
pub mod clipboard;
pub mod difflib;
pub mod helpers;
pub mod options;
pub mod paths;
mod python_compat;
pub mod recovery;
pub mod scheduler;
pub mod secure_config;
pub mod state;
pub mod urls;

pub use accounts::{
    AccountActionOutcome, AccountEditorState, AccountRow, ActivateProfileOutcome,
    DeleteProfileOutcome, ForgetSecretOutcome, LOCAL_CALLBACK_DELIVERED, LOCAL_CALLBACK_FAILED,
    OAuthResponseOutcome, PIXIV_CODE_SENT, PreparedAccountAction, ProfileForm, SaveProfileOutcome,
    UiMessage, account_row, activate_profile, delete_profile, forget_secret, load_profile,
    prepare_account_action, save_profile, submit_oauth_response,
};
pub use clipboard::{
    CLIPBOARD_STATUS_TIMEOUT_MS, ClipboardInbox, ClipboardInboxOutcome, MAX_CLIPBOARD_TEXT_CHARS,
    MAX_CLIPBOARD_URLS, clipboard_url_candidates, find_http_urls,
};
pub use difflib::{get_close_matches, sequence_ratio};
pub use gdl_core::redact_oauth_output;
pub use helpers::{
    ACCOUNT_AUTH_LABELS, LibraryImport, OAUTH_SITES, USERNAME_PASSWORD_SITES, account_action_argv,
    account_auth_label, account_site_error, browser_cookie_source, common_account_profile_id,
    default_account_cache_path, default_account_cache_path_in, format_schedule_timestamp,
    installed_extractor_categories, interrupted_recovery_commands, library_credentials_warning,
    library_entries_from_jobs, library_queue_text, library_records_to_database_text,
    normalize_clipboard_url_candidate, oauth_target, split_browser_cookie_source,
};
pub use options::{apply_queue_arguments, filter_arguments, option_arguments};
pub use paths::{
    account_cache_dir, account_cache_dir_in, legacy_history_path, managed_gallery_dl,
    managed_python, managed_venv_dir, managed_venv_dir_in, secure_runtime_dir,
    secure_runtime_dir_in,
};
pub use recovery::{RECOVERY_TITLE, RecoveryStore, RecoveryUi, offer_crash_recovery};
pub use scheduler::{
    SCHEDULE_RETRY_SECONDS, ScheduleCommandText, ScheduleForm, ScheduleStore, SchedulerHost,
    poll_schedules, prepare_schedule_commands, restore_queue_after_scheduled_run,
};
pub use secure_config::{SecureConfigManager, cleanup_stale_secure_configs};
pub use state::{
    INBOX_SETTINGS_SAVED, InboxSettings, ManagementState, RecoveredDatabaseNotice,
    initialize_management_state, recovered_database_notice, start_management_services,
};
pub use urls::{ParsedUrl, parse_url};
