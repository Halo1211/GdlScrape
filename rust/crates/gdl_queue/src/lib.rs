//! Non-GUI port of `gallery_dl_app/queue_controller.py` (queue model,
//! import/export, deduplication, reordering, status/counts, autosave and
//! recovery, and job scheduling to workers).
//!
//! Qt is not used: table/message/dialog widgets become plain state plus
//! [`QueueServices`] callbacks, signals become [`QueueWorkerEvent`]
//! values on an `std::sync::mpsc` channel, `QThread` workers sit behind
//! the [`QueueWorker`]/[`WorkerFactory`] traits (concrete workers use
//! `std::thread` + `std::process` argument lists in `gdl_worker`), and
//! `QTimer` debounce/delayed-start wakeups are polled by the GUI loop
//! through `poll_debounce`/`poll_delayed_start`. Blocking import,
//! filesystem and subprocess work never runs on the caller's thread in
//! the real worker; the controller itself only does bounded in-memory
//! work plus atomic autosave writes, and no shell is ever spawned here
//! (`open_path` in `gdl_core` uses an argument list).
//!
//! # Checklist: Python (`queue_controller.py`) -> Rust
//!
//! Module level:
//!
//! | Python | Rust | Status |
//! | --- | --- | --- |
//! | `MAX_XLSX_UNCOMPRESSED_BYTES` | `import::MAX_XLSX_UNCOMPRESSED_BYTES` | ✅ |
//! | `MAX_XLSX_ARCHIVE_MEMBERS` | `import::MAX_XLSX_ARCHIVE_MEMBERS` | ✅ |
//! | `MAX_XLSX_COLUMNS` | `import::MAX_XLSX_COLUMNS` | ✅ |
//! | `MAX_XLSX_CELLS` | `import::MAX_XLSX_CELLS` | ✅ |
//! | `QUEUE_SNAPSHOT_FIELDS` | `controller::QUEUE_SNAPSHOT_FIELDS` (+ `QueueSnapshot`) | ✅ |
//! | `_validate_import_record` | `import::validate_import_record` | ✅ |
//! | `_validate_import_headers` | `import::validate_import_headers` | ✅ |
//! | `validate_xlsx_archive` | `import::validate_xlsx_archive` (zip crate) | ✅ |
//!
//! `QueueControllerMixin` (state lives on `controller::QueueController`):
//!
//! | Python | Rust | Status |
//! | --- | --- | --- |
//! | `_refresh_env` | `QueueController::refresh_env` | ✅ (label/style widgets: GUI, nanti) |
//! | `_set_running_ui` | `QueueController::set_running_ui` / `running_ui_flags` | ✅ (widget enabling: GUI, nanti) |
//! | `_update_counts` | `QueueController::update_counts` (`QueueCounts`) | ✅ (label/status-bar painting: GUI, nanti) |
//! | `_refresh_eta` | `QueueController::refresh_eta` / `eta_text_at` | ✅ (label painting: GUI, nanti) |
//! | `_log_line_visible` | `controller::log_line_visible` | ✅ |
//! | `append_log` | `QueueController::append_log` (`LogBuffer::append`) | ✅ (120 ms QTimer flush: GUI/poll, nanti) |
//! | `_flush_pending_log_lines` | `LogBuffer::flush_pending` | ✅ (scrollbar/widget append: GUI, nanti) |
//! | `refresh_log_view` | `LogBuffer::refresh_view` / `refresh_log_view` | ✅ (widget clear/set: GUI, nanti) |
//! | `on_text_changed` | `QueueController::on_text_changed` / `poll_debounce` | ✅ (QTimer: GUI loop, nanti) |
//! | `_rebuild_from_text` | `QueueController::rebuild_from_text` | ✅ (table repaint via display model) |
//! | `import_file` | `QueueController::import_file` + `import::read_import_as_commands` | ✅ (QFileDialog: GUI, nanti) |
//! | `read_csv_as_commands` | `import::read_csv_as_commands` / `read_csv_as_commands_from_text` (+ CPython `Sniffer` port) | ✅ |
//! | `read_xlsx_as_commands` | `import::read_xlsx_as_commands` (calamine) | ✅ |
//! | `paste_clipboard` | `QueueController::paste_clipboard_text` | ✅ (clipboard read: GUI, nanti) |
//! | `clear_input` | `QueueController::clear_input` | ✅ (QMessageBox.question: `QueueServices::confirm`; widgets: GUI, nanti) |
//! | `_stable_table_font` | — | GUI, nanti |
//! | `status_item` | `controller::status_color` (+ `STATUS_COLORS`) | ✅ (QTableWidgetItem/QFont/QColor painting: GUI, nanti) |
//! | `service_item` | `controller::service_color` (+ `SERVICE_COLORS`) | ✅ (QTableWidgetItem/QFont/QColor painting: GUI, nanti) |
//! | `populate_queue_table` | `QueueController::populate_queue_table` (display model) | ✅ (table painting: GUI, nanti) |
//! | `set_queue_status` | `QueueController::set_queue_status` | ✅ |
//! | `set_queue_stats` | `QueueController::set_queue_stats` | ✅ |
//! | `apply_queue_filter` | `QueueController::apply_queue_filter` | ✅ (row hiding: GUI, nanti) |
//! | `selected_indices` | `QueueController::selected_indices` | ✅ |
//! | `show_queue_context_menu` | `controller::QUEUE_CONTEXT_MENU_ACTIONS` | ✅ (QMenu construction/exec: GUI, nanti) |
//! | `_clear_result_state` | `QueueController::clear_result_state` | ✅ |
//! | `_capture_queue_state` | `QueueController::capture_queue_state` | ✅ |
//! | `_restore_queue_state` | `QueueController::restore_queue_state` | ✅ (selection model painting: GUI, nanti) |
//! | `sync_editor_from_jobs` | `QueueController::sync_editor_from_jobs` (+ `database_text_from_jobs`) | ✅ |
//! | `copy_selected_url` | `QueueController::copy_selected_url` | ✅ (clipboard write: GUI, nanti) |
//! | `copy_selected_command` | `QueueController::copy_selected_command` | ✅ (clipboard write: GUI, nanti) |
//! | `open_selected_destination` | `QueueController::open_selected_destination` | ✅ |
//! | `_flush_pending_text_edits` | `QueueController::flush_pending_text_edits` | ✅ |
//! | `move_selected` | `QueueController::move_selected` | ✅ |
//! | `move_selected_top` | `QueueController::move_selected_top` | ✅ |
//! | `move_selected_bottom` | `QueueController::move_selected_bottom` | ✅ |
//! | `delete_selected` | `QueueController::delete_selected` | ✅ |
//! | `remove_exact_duplicates` | `QueueController::remove_exact_duplicates` (+ `exact_duplicate_groups`) | ✅ (QMessageBox.question: confirm callback) |
//! | `current_run_indices` | `QueueController::current_run_indices` | ✅ |
//! | `validate_targets_before_start` | `QueueController::validate_targets_before_start` | ✅ (QMessageBox.question: confirm callback) |
//! | `start_download` | `QueueController::start_download` / `poll_delayed_start` | ✅ (QTimer: GUI loop, nanti; QMessageBox: confirm callback) |
//! | `_start_download_now` | `QueueController::start_download_now` / `start_download_now_with` | ✅ |
//! | `_start_indices` | `QueueController::start_indices` | ✅ (DownloadWorker construction: `WorkerFactory`; concrete worker: `gdl_worker` crate) |
//! | `_rollback_failed_worker_start` | `QueueController::rollback_failed_worker_start` | ✅ (QApplication.processEvents: `drain_worker_events`) |
//! | `_prepare_result_sets_for_run` | `QueueController::prepare_result_sets_for_run` | ✅ |
//! | `_current_run_has_errors` | `QueueController::current_run_has_errors` | ✅ |
//! | `_discard_pending_queue_items` | `QueueController::discard_pending_queue_items` (`SharedTaskQueue::discard_pending`) | ✅ |
//! | `_report_persistence_failure` | `QueueController::report_persistence_failure` | ✅ |
//! | `setup_worker_table` | `QueueController::setup_worker_table` (worker-row model) | ✅ (table painting: GUI, nanti) |
//! | `toggle_pause` | `QueueController::toggle_pause` / `pause_button_label` | ✅ (button text: GUI, nanti) |
//! | `stop_download` | `QueueController::stop_download` | ✅ |
//! | `retry_failed` | `QueueController::retry_failed` | ✅ |
//! | `retry_selected` | `QueueController::retry_selected` | ✅ |
//! | `cancel_selected` | `QueueController::cancel_selected` | ✅ |
//! | `on_worker_log` | `QueueController::on_worker_log` | ✅ |
//! | `on_job_started` | `QueueController::on_job_started` | ✅ |
//! | `on_worker_status` | `QueueController::on_worker_status` | ✅ |
//! | `on_job_done` | `QueueController::on_job_done` | ✅ |
//! | `on_worker_finished` | `QueueController::on_worker_finished` | ✅ (status-bar/refresh painting: GUI, nanti) |
//! | `QueueControllerMixin` widget construction (tables, buttons, timers, clipboard, dialogs, context menu execution) | — | GUI, nanti |
//!
//! Cross-mixin collaborators reached through `self` in Python, abstracted
//! as [`QueueServices`] callbacks (their own ports live in their crates):
//! `show_compact_message`, `QMessageBox.question`, `feature_store.*`,
//! `write_history`, `prepare_active_account_config`,
//! `cleanup_run_account_config`, `run_preflight_audit`, `notify_finished`.
//!
//! Autosave/recovery (called from this module as `autosave_session`):
//! `QueueController::autosave_session` persists the redacted editor text
//! as the Python autosave `{"schema": 4, "commands": ...}` payload
//! atomically (full GUI session fields belong to the system-tools port),
//! and `restore_autosave`/`recover_autosave_commands` read it back;
//! `_restore_queue_after_scheduled_run` (management call site) is ported
//! as `QueueController::restore_queue_after_scheduled_run` using the
//! snapshot above, while scheduler dispatch itself is GUI/other-crate,
//! nanti.
//!
//! Known representation differences: XLSX declared dimensions come from
//! calamine's used range (openpyxl reads the sheet dimension tag),
//! integral numeric XLSX cells render as integers like openpyxl's
//! `int` conversion (calamine reports them as `Float`), and
//! `csv.Sniffer`'s unrestricted delimiter for `has_header` can only be
//! an ASCII byte for the Rust csv reader (non-ASCII delimiters fall back
//! to Python's `except csv.Error: has_header = True` path).

pub mod controller;
pub mod import;
pub mod run;
pub mod services;
pub mod task_queue;
pub mod worker;

pub use controller::{
    LOG_FLUSH_THRESHOLD, LogBuffer, MAX_LOG_LINES, QUEUE_CONTEXT_MENU_ACTIONS,
    QUEUE_SNAPSHOT_FIELDS, QueueController, QueueCounts, QueueSnapshot, ReadyLabel, RunningUiFlags,
    SERVICE_COLORS, STATUS_COLORS, TEXT_DEBOUNCE_MS, WORKER_DETAIL_KEEP_CHARS,
    WORKER_DETAIL_MAX_CHARS, WorkerRow, chars_take, database_text_from_jobs,
    default_retry_strategy, duplicate_excess_count, exact_duplicate_groups, log_line_visible,
    now_seconds, service_color, status_color,
};
pub use import::{
    KNOWN_IMPORT_HEADERS, MAX_XLSX_ARCHIVE_MEMBERS, MAX_XLSX_CELLS, MAX_XLSX_COLUMNS,
    MAX_XLSX_UNCOMPRESSED_BYTES, SniffedDialect, csv_has_header, group_thousands,
    read_csv_as_commands, read_csv_as_commands_from_text, read_import_as_commands,
    read_xlsx_as_commands, sniff_csv_dialect, validate_import_headers, validate_import_record,
    validate_import_text, validate_xlsx_archive,
};
pub use services::{NoopQueueServices, QueueServices};
pub use task_queue::{QueueTask, RunFlags, SharedTaskQueue};
pub use worker::{NullWorkerFactory, QueueWorker, QueueWorkerEvent, WorkerContext, WorkerFactory};
