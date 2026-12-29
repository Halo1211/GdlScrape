//! GdlScrape desktop GUI (Slint), ported from the PySide6 application in
//! `gallery_dl_app` (`window.py`, `ui_shell.py`, `dashboard_ui.py`,
//! `themes.py`).  See `ui/theme.slint` for the full theme comparison table
//! and `UI_CHECKLIST.md` for the Python -> Slint element checklist.
//!
//! Module layout: `app` owns the window, controller wiring and the modal
//! confirmation state; `pages::<page>` holds the per-page controller glue
//! (dashboard, transfers, log, workers, history, run, tools, system).
//!
//! Rules carried over from ARCHITECTURE.md:
//! * no shell is ever spawned — gallery-dl runs from an argument list
//!   without a shell (`Command::new(..).args(..)`), and folders are opened
//!   through `gdl_core::open_path` (also an argument list);
//! * every string that can reach the log/status/exports passes through
//!   `gdl_core::redact_sensitive_text` first;
//! * blocking work (file import/export, config probes, folder scans,
//!   `gallery-dl --version`) runs on worker threads, never on the GUI
//!   thread; results return through `slint::invoke_from_event_loop`;
//! * downloads run through `gdl_queue::QueueController` with the concrete
//!   `gdl_worker::DownloadWorkerFactory`, so subprocess work stays on the
//!   worker threads exactly like the Python `DownloadWorker` QThreads.

// No console window in release builds; `cargo run` keeps stdout for logs.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod pages;
mod persistence;

fn main() -> std::process::ExitCode {
    app::main()
}
