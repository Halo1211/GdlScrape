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
//! | `_build_scheduler_tab` | `scheduler::prepare_schedule_commands` + `ScheduleStore` | GUI, nanti (save/delete use `gdl_store` + `next_schedule_time`) |
//! | `_build_inbox_tab` | `ManagementState` inbox fields | GUI, nanti |
//! | `_build_accounts_tab` | `accounts::*` | GUI, nanti (profile logic ported) |
//! | `_build_options_tab` | `options::*` + `gdl_logic` | GUI, nanti (apply logic ported) |
//! | `_managed_python` | `paths::managed_python` | ✅ |
//! | `_managed_gallery_dl` | `paths::managed_gallery_dl` | ✅ |
//! | `_build_runtime_tab` | `paths::*` | GUI, nanti (process installation orchestration) |
//!
//! Account editor closures (`_build_accounts_tab`):
//!
//! | Python | Rust | Status |
//! | --- | --- | --- |
//! | `refresh` (table painting) | — | GUI, nanti |
//! | `read_account` | `accounts::activate_profile`/`forget_secret`/`delete_profile` error paths | ✅ |
//! | `save` | `accounts::save_profile` | ✅ |
//! | `activate` | `accounts::activate_profile` | ✅ |
//! | `forget_secret` | `accounts::forget_secret` | ✅ |
//! | `delete` | `accounts::delete_profile` | ✅ |
//! | `run_account_action` | `accounts::prepare_account_action` | ✅ (QProcess start: GUI, nanti) |
//! | `submit_oauth_response` | `accounts::submit_oauth_response` | ✅ (network GET: GUI, nanti) |
//! | `selected_site` / `select_site` / `populate_sites` / `update_method` / `site_changed` / `use_new_cache` / `browse_cookie` | `ProfileForm::clear` for the form defaults | GUI, nanti |
//! | `append_process_output` / `read_process_output` / `process_finished` / `process_error` | `accounts::OAuthResponseOutcome` message channel | GUI, nanti |
//! | `clear_form` | `ProfileForm::clear` / `AccountEditorState::clear` | ✅ (widget updates: GUI, nanti) |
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
    AccountActionOutcome, AccountEditorState, ActivateProfileOutcome, DeleteProfileOutcome,
    ForgetSecretOutcome, LOCAL_CALLBACK_DELIVERED, LOCAL_CALLBACK_FAILED, OAuthResponseOutcome,
    PIXIV_CODE_SENT, PreparedAccountAction, ProfileForm, SaveProfileOutcome, UiMessage,
    activate_profile, delete_profile, forget_secret, prepare_account_action, save_profile,
    submit_oauth_response,
};
pub use clipboard::{
    CLIPBOARD_STATUS_TIMEOUT_MS, ClipboardInbox, ClipboardInboxOutcome, MAX_CLIPBOARD_TEXT_CHARS,
    MAX_CLIPBOARD_URLS, clipboard_url_candidates, find_http_urls,
};
pub use difflib::{get_close_matches, sequence_ratio};
pub use gdl_core::redact_oauth_output;
pub use helpers::{
    ACCOUNT_AUTH_LABELS, OAUTH_SITES, USERNAME_PASSWORD_SITES, account_action_argv,
    account_auth_label, account_site_error, browser_cookie_source, common_account_profile_id,
    default_account_cache_path, default_account_cache_path_in, format_schedule_timestamp,
    installed_extractor_categories, interrupted_recovery_commands,
    library_records_to_database_text, normalize_clipboard_url_candidate, oauth_target,
    split_browser_cookie_source,
};
pub use options::{apply_queue_arguments, filter_arguments, option_arguments};
pub use paths::{
    account_cache_dir, account_cache_dir_in, legacy_history_path, managed_gallery_dl,
    managed_python, managed_venv_dir, managed_venv_dir_in, secure_runtime_dir,
    secure_runtime_dir_in,
};
pub use recovery::{RECOVERY_TITLE, RecoveryStore, RecoveryUi, offer_crash_recovery};
pub use scheduler::{
    SCHEDULE_RETRY_SECONDS, ScheduleCommandText, ScheduleStore, SchedulerHost, poll_schedules,
    prepare_schedule_commands, restore_queue_after_scheduled_run,
};
pub use secure_config::{SecureConfigManager, cleanup_stale_secure_configs};
pub use state::{
    ManagementState, RecoveredDatabaseNotice, initialize_management_state,
    recovered_database_notice, start_management_services,
};
pub use urls::{ParsedUrl, parse_url};
