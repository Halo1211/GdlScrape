//! Non-GUI port of `gallery_dl_app/reports.py` (diagnostics, exports,
//! parsing-adjacent helpers, redaction boundaries and file/spreadsheet
//! writing), plus the spreadsheet-template writers exercised by
//! `tests/test_spreadsheet_exports.py`.
//!
//! Qt is not used: signals become `std::sync::mpsc` channel outcomes and
//! callbacks, `QThread` becomes `std::thread`, file dialogs and message
//! boxes are the caller's responsibility (paths and `ReportMessage`s are
//! passed in/out), and clipboard access stays with the future GUI.
//! Blocking filesystem work runs on the thread behind
//! [`CancellableFileTask`] or off the caller's thread; nothing here spawns
//! a shell (`open_path` in `gdl_core` uses an argument list).
//!
//! # Checklist: Python (`reports.py`) -> Rust
//!
//! | Python | Rust | Status |
//! | --- | --- | --- |
//! | `app_data_backup_members` | `reports::app_data_backup_members` | ✅ |
//! | `_app_data_backup_entries` | `reports::_app_data_backup_entries` | ✅ |
//! | `write_app_data_backup` | `reports::write_app_data_backup` | ✅ |
//! | `_write_sqlite_backup` | `reports::_write_sqlite_backup` | ✅ |
//! | `scan_output_tree` | `reports::scan_output_tree` (+ `_default`) | ✅ |
//! | `CancellableFileTask` (QThread + signals) | `reports::CancellableFileTask` (`std::thread` + `mpsc`) | ✅ (no Qt) |
//! | `is_restorable_autosave` | `reports::is_restorable_autosave` | ✅ |
//! | `ReportsMixin._load_autosave_silently` | `reports::load_autosave_silently` | ✅ (label setText: GUI, nanti) |
//! | `ReportsMixin._safe_write_file` | `reports::safe_write_file` | ✅ |
//! | `ReportsMixin.export_failed` | `reports::export_failed_text` / `write_failed_export` | ✅ (file dialog: GUI, nanti) |
//! | `ReportsMixin.export_logs` | `reports::export_logs_text` / `write_logs_export` | ✅ (file dialog: GUI, nanti) |
//! | `ReportsMixin.export_txt` | `reports::export_txt_text` / `write_txt_export` | ✅ (file dialog: GUI, nanti) |
//! | `ReportsMixin.error_report` | `reports::error_report_html` / `write_error_report` | ✅ (file dialog: GUI, nanti) |
//! | `ReportsMixin.diagnostic_data` | `reports::diagnostic_data` / `diagnostic_data_with` | ✅ |
//! | `ReportsMixin.diagnostic_html` | `reports::diagnostic_html` | ✅ |
//! | `ReportsMixin.export_audit_report` | `reports::export_audit_report` / `write_audit_report` | ✅ (file dialog: GUI, nanti) |
//! | `ReportsMixin.analyze_log_lines` | `reports::analyze_log_lines` / `LogLineCounts` | ✅ |
//! | `ReportsMixin.show_log_analyzer` | `reports::log_analyzer_text` | ✅ (dialog: GUI, nanti) |
//! | `ReportsMixin.export_error_summary_csv` | `reports::error_summary_csv_text` / `write_error_summary_csv` | ✅ (file dialog: GUI, nanti) |
//! | `ReportsMixin.toggle_audit_mode` | `reports::toggle_audit_mode` | ✅ (autosave side effect: caller) |
//! | `ReportsMixin.run_preflight_audit` | `reports::preflight_audit_issues` / `run_preflight_audit` | ✅ (QMessageBox.question: callback) |
//! | `ReportsMixin.show_dependency_helper` | `reports::dependency_helper_text` | ✅ (dialog: GUI, nanti) |
//! | `ReportsMixin.open_gallery_dl_archive_help` | `reports::gallery_dl_archive_help_text` | ✅ (dialog: GUI, nanti) |
//! | `ReportsMixin.export_archive_config_example` | `reports::export_archive_config_example` | ✅ (file dialog: GUI, nanti) |
//! | `ReportsMixin.open_app_data_dir` | `reports::open_app_data_dir` | ✅ (clipboard write: GUI, nanti) |
//! | `ReportsMixin.backup_config_file` | `reports::backup_config_file` | ✅ |
//! | `ReportsMixin.backup_app_data` | `reports::backup_app_data_guard`, `start_app_data_backup_task`, `backup_completed_message` | ✅ (dialog/status bar: GUI, nanti) |
//! | `ReportsMixin.scan_output_folder` | `reports::scan_output_guard`, `format_scan_output_message`, `start_scan_output_task` | ✅ (status bar: GUI, nanti) |
//! | `ReportsMixin._ui_translate_text` | `reports::ui_translate_text` + `DIALOG_TRANSLATION_PAIRS` | ✅ (caller supplies `_translation_pairs`) |
//! | `ReportsMixin.show_compact_message` | `reports::prepare_compact_message` | ✅ (QDialog construction: GUI, nanti) |
//! | `ReportsMixin.show_scroll_message` | `reports::prepare_scroll_message` | ✅ (QDialog construction: GUI, nanti) |
//! | `UiShellMixin._csv_template_text` (spreadsheet tests) | `spreadsheet::csv_template_text` | ✅ |
//! | `UiShellMixin._xlsx_append_literal_row` / `_xlsx_write_text_sheet` | `spreadsheet::write_xlsx_text_sheet` | ✅ |
//! | `UiShellMixin._xlsx_write_database_sheet` | `spreadsheet::write_xlsx_database_sheet` | ✅ |
//! | `UiShellMixin._xlsx_save_atomic` | `spreadsheet::xlsx_save_atomic` | ✅ |
//! | `UiShellMixin.export_csv_template` | `spreadsheet::write_csv_template` | ✅ (file dialog: GUI, nanti) |
//! | `UiShellMixin.export_xlsx_template` | `spreadsheet::write_xlsx_template` / `build_template_workbook` | ✅ (file dialog: GUI, nanti) |
//! | `UiShellMixin.export_template_pack` | `spreadsheet::export_template_pack` | ✅ (folder dialog: GUI, nanti) |
//! | `UiShellMixin.sample_csv_rows` / `sample_txt_database` / `database_help_text` | `spreadsheet::sample_csv_rows` / `sample_txt_database` / `database_help_text` | ✅ |
//! | `ReportsMixin` widget construction (`QDialog`, layouts, `action_icon`, `QApplication.clipboard`, status bar) | — | GUI, nanti |
//!
//! Known representation differences (unavoidable without a Python/QT
//! runtime): `diagnostic_data`'s `platform`/`python` strings come from
//! `std::env::consts` and the crate version instead of
//! `platform.platform()`/`sys.version`, and `dependency_status` is the
//! `gdl_core` executable probe (BTreeMap order) rather than the Python
//! module-import probe.

pub mod reports;
pub mod spreadsheet;

pub use reports::*;
pub use spreadsheet::{
    DATABASE_HELP_TEXT_EN, DATABASE_HELP_TEXT_ID, build_template_workbook, csv_template_text,
    database_help_text, export_template_pack, sample_csv_rows, sample_txt_database,
    write_csv_template, write_xlsx_database_sheet, write_xlsx_template, write_xlsx_text_sheet,
    xlsx_save_atomic,
};
