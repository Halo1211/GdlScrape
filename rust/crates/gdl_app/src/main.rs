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

// The generated Slint bindings internally use `unwrap()`; this crate's own
// code avoids it (see the workspace lint).  The allow is scoped to generated
// code only via `include_modules!` in `app`.
#![allow(clippy::unwrap_used)]

mod app;
mod pages;

fn main() -> std::process::ExitCode {
    app::main()
}
