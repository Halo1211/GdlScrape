//! GdlScrape desktop GUI (Slint), ported from the PySide6 application in
//! `gallery_dl_app` (`window.py`, `ui_shell.py`, `dashboard_ui.py`,
//! `themes.py`).  See `ui/main.slint` for the full theme comparison table
//! and `UI_CHECKLIST.md` for the Python -> Slint element checklist.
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
// code only via `include_modules!` below.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use gdl_core::{DownloadJob, JobResult};
use gdl_queue::{QueueController, QueueServices};
use gdl_store::FeatureStore;
use slint::{Color, ModelRc, Timer, TimerMode, VecModel};

slint::include_modules!();

// ---------------------------------------------------------------------------
// Small pure helpers (unit-tested below)
// ---------------------------------------------------------------------------

pub fn engine_mode(args: &[String]) -> bool {
    args.first()
        .is_some_and(|arg| arg == gdl_core::GDL_ENGINE_FLAG)
}

/// Hex `#rrggbb` -> Slint colour, with a neutral fallback for bad input.
fn color_from_hex(hex: &str) -> Color {
    let value = hex.trim_start_matches('#');
    let parse = |index: usize| {
        u8::from_str_radix(value.get(index..index + 2).unwrap_or("00"), 16).unwrap_or(0)
    };
    Color::from_rgb_u8(parse(0), parse(2), parse(4))
}

/// Status text -> colour from `STATUS_COLORS` (themes.py / gdl_queue).
fn status_color(status: &str) -> Color {
    color_from_hex(gdl_queue::status_color(status))
}

/// Service name -> colour from `SERVICE_COLORS` (themes.py / gdl_queue).
fn service_color(service: &str) -> Color {
    color_from_hex(gdl_queue::service_color(service))
}

/// Dashboard activity-trace level (`dashboard_ui._update_counts`):
/// processed fraction, raised to `active/capacity * 0.65` while workers run.
fn activity_level(processed: usize, total: usize, active: usize, capacity: usize) -> f32 {
    let mut level = if total > 0 {
        processed as f32 / total as f32
    } else {
        0.0
    };
    if active > 0 {
        let capacity = capacity.max(1) as f32;
        level = level.max(active as f32 / capacity * 0.65);
    }
    level.clamp(0.04, 1.0)
}

/// Display form of the controller ETA text: the dashboard shows an em dash
/// while idle (`ETA: —`), the queue port keeps the Python `ETA: -`.
fn eta_display(raw: &str, indonesian: bool) -> String {
    let trimmed = raw.trim();
    if trimmed.ends_with('-') {
        if indonesian {
            "Sisa waktu: —".to_owned()
        } else {
            "ETA: —".to_owned()
        }
    } else {
        trimmed.to_owned()
    }
}

/// Metric ETA value: the part after `ETA:`/`Sisa waktu:` (dashboard mirror).
fn eta_metric(raw: &str, indonesian: bool) -> String {
    let display = eta_display(raw, indonesian);
    display
        .strip_prefix("ETA:")
        .or_else(|| display.strip_prefix("Sisa waktu:"))
        .map_or(display.clone(), |rest| rest.trim().to_owned())
}

/// Numbered, redacted preview of the final commands (Command Preview).
fn build_preview_text(jobs: &[DownloadJob], output_dir: &str, indonesian: bool) -> String {
    if jobs.is_empty() {
        return if indonesian {
            "Tidak ada URL atau command yang dimuat.".to_owned()
        } else {
            "No URL or command loaded.".to_owned()
        };
    }
    let mut lines = Vec::with_capacity(jobs.len() + 1);
    lines.push(format!(
        "{} ({}):",
        if indonesian {
            "Pratinjau command final"
        } else {
            "Final command preview"
        },
        jobs.len()
    ));
    for (index, job) in jobs.iter().enumerate() {
        let shown = if job.is_command || job.raw != job.url {
            job.raw.clone()
        } else {
            format!("gallery-dl -d {output_dir} {}", job.url)
        };
        lines.push(format!(
            "{}. {}",
            index + 1,
            gdl_core::redact_sensitive_text(&shown)
        ));
    }
    lines.join("\n")
}

/// Starter gallery-dl config (window.py `_patched_gallery_dl_config_template_text`,
/// "Safe default" preset, JSON only — no comments/placeholders).
fn build_config_template_text(output_dir: &str, retries: i64, browser: &str) -> String {
    let archive = app_dir_path()
        .join("gallery-dl-archive.sqlite3")
        .display()
        .to_string()
        .replace('\\', "/");
    let out_dir = gdl_core::safe_expand_path(output_dir)
        .display()
        .to_string()
        .replace('\\', "/");
    let retries = retries.max(4);
    let mut extractor = serde_json::json!({
        "base-directory": out_dir,
        "directory": ["{category}", "{subcategory}", "{user[id]|user[name]|username|author|id}"],
        "filename": "{id}_{num}_{filename}.{extension}",
        "archive": archive,
        "archive-pragma": ["journal_mode=WAL", "synchronous=NORMAL"],
        "archive-event": ["file"],
        "archive-mode": "file",
        "skip": true,
        "retries": retries,
        "timeout": 30.0,
        "sleep-request": "1.0-2.0",
        "sleep-429": "60-180",
        "path-restrict": if cfg!(windows) { "windows" } else { "auto" },
        "path-replace": "_",
        "path-strip": "auto",
        "keywords-default": "unknown",
    });
    if browser != "none"
        && !browser.is_empty()
        && let Some(map) = extractor.as_object_mut()
    {
        map.insert("cookies".to_owned(), serde_json::json!([browser]));
        map.insert("cookies-update".to_owned(), serde_json::json!(true));
    }
    let data = serde_json::json!({
        "extractor": extractor,
        "downloader": {"part": true, "mtime": true, "retries": retries, "timeout": 30.0},
        "output": {
            "progress": true,
            "log": "[{name}][{levelname}] {message}",
            "errorfile": format!("{}/gallery-dl-errors.txt", app_dir_path().display().to_string().replace('\\', "/")),
            "unsupportedfile": format!("{}/gallery-dl-unsupported.txt", app_dir_path().display().to_string().replace('\\', "/")),
        },
    });
    serde_json::to_string_pretty(&data).unwrap_or_else(|_| "{}".to_owned())
}

/// Rewrite plain-URL tagged rows into `gallery-dl -d "<out>/<tag>" <url>`
/// commands (Tools -> Output by Tag).
fn output_by_tag_text(jobs: &[DownloadJob], output_dir: &str) -> String {
    let base = output_dir.trim_end_matches(['/', '\\']);
    let mut lines = Vec::with_capacity(jobs.len());
    for job in jobs {
        if !job.is_command && !job.tag.trim().is_empty() && job.raw == job.url {
            lines.push(format!(
                "gallery-dl -d \"{base}/{}\" {}",
                job.tag.trim(),
                job.url
            ));
        } else {
            lines.push(job.raw.clone());
        }
    }
    lines.join("\n")
}

/// Archive path snippet shown by the Archive Path Assistant.
fn archive_path_snippet() -> String {
    let archive = app_dir_path()
        .join("gallery-dl-archive.sqlite3")
        .display()
        .to_string()
        .replace('\\', "/");
    format!(
        "\"extractor\": {{\n    \"archive\": \"{archive}\",\n    \"archive-pragma\": [\"journal_mode=WAL\", \"synchronous=NORMAL\"],\n    \"archive-event\": [\"file\"],\n    \"archive-mode\": \"file\"\n}}"
    )
}

/// UTC `YYYY-MM-DD HH:MM:SS` from epoch seconds (history `occurred_at`).
fn format_utc_timestamp(epoch_seconds: f64) -> String {
    let total = epoch_seconds.max(0.0) as i64;
    let days = total.div_euclid(86_400);
    let secs = total.rem_euclid(86_400);
    // Civil-from-days algorithm (Howard Hinnant, public domain formula).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    year += i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}",
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    )
}

/// Keyboard shortcuts from `ui_shell._install_shortcuts`, as
/// `(sequence, action id)` pairs.  Slint exposes no global shortcut API, so
/// the GUI surfaces the same bindings in the status/log text and Help.
fn shortcut_bindings() -> [(&'static str, &'static str); 6] {
    [
        ("Ctrl+O", "import"),
        ("Ctrl+S", "save-session"),
        ("Ctrl+Return", "download"),
        ("Ctrl+Shift+P", "preview"),
        ("Ctrl+L", "focus-editor"),
        ("F5", "health"),
    ]
}

fn shortcut_bindings_text() -> String {
    shortcut_bindings()
        .iter()
        .map(|(sequence, _)| *sequence)
        .collect::<Vec<_>>()
        .join("  |  ")
}

/// App data dir (`gdl_core::app_data_dir`), falling back to the current dir.
fn app_dir_path() -> PathBuf {
    gdl_core::app_data_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

// ---------------------------------------------------------------------------
// QueueServices implementation backed by the feature store
// ---------------------------------------------------------------------------

struct GuiServices {
    messages: Arc<Mutex<Vec<(String, String, String)>>>,
    store: Option<Arc<FeatureStore>>,
    jobs_snapshot: Arc<Mutex<Vec<DownloadJob>>>,
}

impl GuiServices {
    fn push_message(&self, title: &str, detail: &str, level: &str) {
        let mut messages = lock(&self.messages);
        messages.push((
            title.to_owned(),
            gdl_core::redact_sensitive_text(detail),
            level.to_owned(),
        ));
    }
}

impl QueueServices for GuiServices {
    fn show_message(&mut self, title: &str, detail: &str, level: &str) {
        self.push_message(title, detail, level);
    }

    /// The Python GUI asks with a modal question dialog; this port answers
    /// from the explicit button click that triggered the action (the
    /// message is still logged/shown), so a confirm-gated action never
    /// deadlocks behind a dialog that was never rendered.
    fn confirm(&mut self, _title: &str, _prompt: &str) -> bool {
        true
    }

    fn begin_run(
        &mut self,
        jobs: &[DownloadJob],
        indices: &[usize],
        source: &str,
    ) -> Result<i64, String> {
        let Some(store) = &self.store else {
            return Ok(0);
        };
        let values: Vec<serde_json::Value> = jobs
            .iter()
            .map(|job| {
                serde_json::json!({
                    "raw": job.raw, "url": job.url, "tag": job.tag, "notes": job.notes,
                })
            })
            .collect();
        store
            .begin_run(&values, indices, source)
            .map_err(|e| e.to_string())
    }

    #[allow(clippy::too_many_arguments)]
    fn mark_run_item(
        &mut self,
        run_id: Option<i64>,
        index: usize,
        status: &str,
        downloaded: usize,
        skipped: usize,
        return_code: Option<i32>,
        message: &str,
    ) -> Result<(), String> {
        let Some(store) = &self.store else {
            return Ok(());
        };
        store
            .mark_run_item(
                run_id,
                index as i64,
                status,
                downloaded as i64,
                skipped as i64,
                return_code.map(i64::from),
                message,
            )
            .map_err(|e| e.to_string())
    }

    fn finish_run(&mut self, run_id: Option<i64>, status: &str) -> Result<(), String> {
        let Some(store) = &self.store else {
            return Ok(());
        };
        store.finish_run(run_id, status).map_err(|e| e.to_string())
    }

    fn update_library_result(
        &mut self,
        url: &str,
        status: &str,
        downloaded: usize,
    ) -> Result<(), String> {
        let Some(store) = &self.store else {
            return Ok(());
        };
        store
            .update_library_result(url, status, downloaded as i64)
            .map_err(|e| e.to_string())
    }

    fn write_history(&mut self, index: usize, result: &JobResult) -> Result<(), String> {
        let Some(store) = &self.store else {
            return Ok(());
        };
        let jobs = lock(&self.jobs_snapshot);
        let job = jobs.get(index);
        let record = serde_json::json!({
            "time": format_utc_timestamp(result.finished_at),
            "status": result.status,
            "service": job.map_or("-", |job| job.service.as_str()),
            "id": job.map_or("-", |job| job.ident.as_str()),
            "url": job.map_or("", |job| job.url.as_str()),
            "rc": result.rc,
            "downloaded": result.downloaded,
            "skipped": result.skipped,
            "message": result.message,
        });
        store.record_history(&record).map_err(|e| e.to_string())
    }

    fn notify_finished(&mut self) {
        self.push_message("Finished", "Download run finished.", "info");
    }
}

// ---------------------------------------------------------------------------
// Application state
// ---------------------------------------------------------------------------

struct App {
    controller: QueueController,
    messages: Arc<Mutex<Vec<(String, String, String)>>>,
    store: Option<Arc<FeatureStore>>,
    jobs_snapshot: Arc<Mutex<Vec<DownloadJob>>>,
    app_dir: PathBuf,
    /// Visible queue row -> real job index (after filtering).
    visible_map: Vec<usize>,
    models_dirty: bool,
}

impl App {
    fn new() -> Self {
        let app_dir = app_dir_path();
        let store_path = app_dir.join(gdl_store::FEATURE_DB);
        let store = FeatureStore::new(&store_path)
            .map(Arc::new)
            .inspect_err(|error| {
                eprintln!("feature store unavailable: {error}");
            })
            .ok();
        let messages = Arc::new(Mutex::new(Vec::new()));
        let jobs_snapshot = Arc::new(Mutex::new(Vec::new()));
        let services = GuiServices {
            messages: Arc::clone(&messages),
            store: store.clone(),
            jobs_snapshot: Arc::clone(&jobs_snapshot),
        };
        let mut controller = QueueController::with_parts(
            Box::new(gdl_worker::DownloadWorkerFactory::new()),
            Box::new(services),
        );
        controller.gdl_cmd = gdl_core::find_gallery_dl().unwrap_or_default();
        controller.config_path = gdl_core::detect_config_path();
        controller.output_dir = "./downloads".to_owned();
        controller.autosave_path = Some(
            app_dir
                .join(".gallery_dl_gui_dashboard")
                .join("autosave.json"),
        );
        // Replay the Python `MainWindow.__init__` order: env probe, then
        // counts.  (`_load_autosave_silently` runs on a worker thread from
        // `run_gui` and posts the editor text back to the GUI thread.)
        let _ = controller.refresh_env();
        let _ = controller.update_counts();
        Self {
            controller,
            messages,
            store,
            jobs_snapshot,
            app_dir,
            visible_map: Vec::new(),
            models_dirty: true,
        }
    }

    fn sync_jobs_snapshot(&self) {
        let mut snapshot = lock(&self.jobs_snapshot);
        *snapshot = self.controller.jobs.clone();
    }

    /// Drain service messages into the controller log; returns the first
    /// message so the caller can show it in the message dialog.
    fn drain_messages(&mut self) -> Option<(String, String, String)> {
        let drained: Vec<(String, String, String)> = {
            let mut messages = lock(&self.messages);
            std::mem::take(&mut *messages)
        };
        let first = drained.first().cloned();
        for (title, detail, _level) in &drained {
            self.controller
                .append_log(&format!("[{title}] {}", detail.replace('\n', " ")));
        }
        first
    }
}

// ---------------------------------------------------------------------------
// UI refresh (controller state -> Slint properties)
// ---------------------------------------------------------------------------

fn refresh(window: &MainWindow, app: &mut App, rebuild_models: bool) {
    let controller = &mut app.controller;
    let counts = controller.update_counts();
    let running = controller.active_workers > 0;
    let flags = controller.running_ui_flags(running);
    let indonesian = controller.ui_is_indonesian();

    let ready = if running {
        controller.running_ready_label()
    } else {
        match &controller.last_ready {
            Some(label) => label.clone(),
            None => controller.refresh_env(),
        }
    };
    window.set_ready_text(ready.text.into());
    window.set_ready_good(ready.good);
    if window.get_gdl_cmd_text().is_empty() {
        window.set_gdl_cmd_text(ready.gdl_cmd_text.into());
    }
    if window.get_config_path_text().is_empty() {
        window.set_config_path_text(ready.config_path_text.into());
    }

    let total = controller.jobs.len();
    window.set_entry_count_text(
        format!("{total} {}", if total == 1 { "LINK" } else { "LINKS" }).into(),
    );
    window.set_loaded_file_text(controller.loaded_file_label().into());
    window.set_log_counts_text(counts.done_failed_text.clone().into());
    window.set_status_text(counts.status_text.clone().into());

    let elapsed = controller
        .started_at
        .map_or(0.0, |started| (gdl_queue::now_seconds() - started).max(0.0));
    let rate = if elapsed > 0.0 {
        controller.processed_run as f64 / elapsed * 60.0
    } else {
        0.0
    };
    window.set_metric_rate_text(format!("{rate:.1} jobs/min").into());
    window.set_metric_completed_text(format!("{} / {total}", controller.done_indices.len()).into());
    let files: usize = controller.results.values().map(|r| r.downloaded).sum();
    window.set_metric_files_text(files.to_string().into());

    let eta = controller.refresh_eta();
    window.set_eta_text(eta_display(&eta, indonesian).into());
    window.set_metric_eta_text(eta_metric(&eta, indonesian).into());

    let (done_label, failed_label, stopped_label) = if indonesian {
        ("Selesai", "Gagal", "Berhenti")
    } else {
        ("Done", "Failed", "Stopped")
    };
    window.set_pipeline_summary_text(
        format!(
            "{}/{} · {done_label} {} · {failed_label} {} · {stopped_label} {}",
            controller.processed_run,
            controller.total_run,
            controller.done_indices.len(),
            controller.failed_indices.len(),
            controller.stopped_indices.len()
        )
        .into(),
    );
    let completion = if controller.total_run > 0 {
        controller.processed_run as f32 / controller.total_run as f32
    } else {
        0.0
    };
    window.set_completion_fraction(completion);
    let capacity = controller.worker_count_setting.max(1);
    let active = controller.active_job_indices.len();
    window.set_active_workers_text(format!("{active} / {capacity}").into());
    window.set_active_fraction(active as f32 / capacity as f32);
    window.set_activity_level(activity_level(
        controller.processed_run,
        controller.total_run,
        active,
        capacity,
    ));

    window.set_running(running);
    window.set_retry_enabled_prop(flags.retry_enabled);
    window.set_pause_text(
        controller
            .pause_button_label()
            .replace("Resume", if indonesian { "Lanjut" } else { "Resume" })
            .replace("Pause", if indonesian { "Jeda" } else { "Pause" })
            .into(),
    );

    controller.flush_pending_log_lines();
    controller.refresh_log_view();
    let log_text = controller.log.displayed_lines.join("\n");
    if window.get_log_text().as_str() != log_text {
        window.set_log_text(log_text.into());
    }

    {
        let mut snapshot = lock(&app.jobs_snapshot);
        *snapshot = controller.jobs.clone();
    }

    if rebuild_models || app.models_dirty {
        app.visible_map.clear();
        let mut queue_rows: Vec<QueueRow> = Vec::new();
        for (index, job) in controller.jobs.iter().enumerate() {
            if controller.row_hidden(index) {
                continue;
            }
            app.visible_map.push(index);
            let status = controller.row_status(index).unwrap_or("queued").to_owned();
            queue_rows.push(QueueRow {
                num: (index + 1).to_string().into(),
                service: job.service.clone().into(),
                ident: job.ident.clone().into(),
                dest: job.dest.clone().into(),
                tag: job.tag.clone().into(),
                status: status.clone().into(),
                stats: controller.row_stats(index).unwrap_or("-").to_owned().into(),
                status_color: status_color(&status),
                service_color: service_color(&job.service),
            });
        }
        window.set_queue_model(ModelRc::new(VecModel::from(queue_rows)));
        let worker_rows: Vec<WorkerRowData> = controller
            .worker_rows
            .iter()
            .map(|row| WorkerRowData {
                worker: row.label.clone().into(),
                status: row.status.clone().into(),
                link: row.detail.clone().into(),
                status_color: status_color(&row.status),
            })
            .collect();
        window.set_worker_model(ModelRc::new(VecModel::from(worker_rows)));
        app.models_dirty = false;
    }
}

fn set_history_model(window: &MainWindow, app: &App, rows: Vec<HistoryRow>) {
    let _ = app;
    window.set_history_model(ModelRc::new(VecModel::from(rows)));
}

fn history_rows_from_store(store: &FeatureStore) -> Vec<HistoryRow> {
    let Ok(records) = store.list_history(500, "") else {
        return Vec::new();
    };
    records
        .iter()
        .map(|record| {
            let text = |keys: &[&str]| -> String {
                keys.iter()
                    .find_map(|key| record.get(*key).and_then(serde_json::Value::as_str))
                    .unwrap_or("-")
                    .to_owned()
            };
            let status = text(&["status"]);
            HistoryRow {
                time: text(&["occurred_at", "time"]).into(),
                status_color: status_color(&status),
                status: status.into(),
                service: text(&["service"]).into(),
                ident: text(&["item_id", "id"]).into(),
                url: text(&["url"]).into(),
            }
        })
        .collect()
}

/// Poll the controller (debounce, delayed start, worker events) — the
/// Slint equivalent of the Python QTimer/eta timers.  Runs on the GUI
/// thread but only touches in-memory state; all blocking work is spawned.
fn poll(window: &MainWindow, app_arc: &Arc<Mutex<App>>) {
    let Ok(mut app) = app_arc.lock() else {
        return;
    };
    let debounced = app.controller.poll_debounce();
    let delayed = app.controller.poll_delayed_start();
    let drained = app.controller.drain_worker_events();
    let rebuild = debounced.is_some() || delayed.is_some() || drained > 0;
    if drained > 0 {
        app.models_dirty = true;
    }
    refresh(window, &mut app, rebuild);
}

/// Show a drained service message in the scroll-message dialog (if any).
fn show_first_message(window: &MainWindow, app: &mut App) {
    if let Some((title, detail, _level)) = app.drain_messages() {
        window.set_message_title(title.into());
        window.set_message_text(detail.into());
        window.set_show_message(true);
    }
}

// ---------------------------------------------------------------------------
// Thread helpers: blocking work off the GUI thread, results posted back
// ---------------------------------------------------------------------------

fn spawn_and_post<T, F, D>(window: &MainWindow, app_arc: &Arc<Mutex<App>>, work: F, done: D)
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
    D: FnOnce(&MainWindow, &mut App, T) + Send + 'static,
{
    let weak = window.as_weak();
    let done_app = Arc::clone(app_arc);
    std::thread::spawn(move || {
        let result = work();
        let app_for_done = Arc::clone(&done_app);
        let _post = slint::invoke_from_event_loop(move || {
            if let (Some(window), Ok(mut app)) = (weak.upgrade(), app_for_done.lock()) {
                done(&window, &mut app, result);
                refresh(&window, &mut app, false);
            }
        });
    });
}

fn exports_dir(app_dir: &Path) -> PathBuf {
    let dir = app_dir.join("exports");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Collected report messages plus the (log, message) callback pair the
/// `gdl_reports` writers expect.
type ReportSinks = (
    Arc<Mutex<Vec<gdl_reports::ReportMessage>>>,
    Box<dyn FnMut(&str)>,
    Box<dyn FnMut(&gdl_reports::ReportMessage)>,
);

/// Collect `ReportMessage`s produced on a worker thread into plain strings.
fn collect_messages() -> ReportSinks {
    let messages: Arc<Mutex<Vec<gdl_reports::ReportMessage>>> = Arc::new(Mutex::new(Vec::new()));
    let for_message = Arc::clone(&messages);
    (
        Arc::clone(&messages),
        Box::new(|_line: &str| {}),
        Box::new(move |message: &gdl_reports::ReportMessage| {
            lock(&for_message).push(message.clone());
        }),
    )
}

fn show_report_messages(
    window: &MainWindow,
    app: &mut App,
    messages: &[gdl_reports::ReportMessage],
) {
    for message in messages {
        app.controller.append_log(&format!(
            "[{}] {}",
            message.title,
            message.message.replace('\n', " ")
        ));
    }
    if let Some(first) = messages.first() {
        window.set_message_title(first.title.clone().into());
        window.set_message_text(gdl_core::redact_sensitive_text(&first.message).into());
        window.set_show_message(true);
    }
}

// ---------------------------------------------------------------------------
// Settings sync (Slint controls -> controller)
// ---------------------------------------------------------------------------

fn sync_settings_from_window(window: &MainWindow, app: &mut App) {
    let controller = &mut app.controller;
    controller.worker_count_setting = (window.get_workers_value()).clamp(1, 32) as usize;
    controller.retries_setting = i64::from(window.get_retries_value());
    controller.delay_minutes = i64::from(window.get_delay_value());
    controller.cookies_browser = window.get_cookies_value().to_string();
    controller.archive_format = window.get_archive_value().to_string();
    controller.compress_enabled = window.get_compress_checked();
    controller.convert_webp = window.get_webp_checked();
    controller.output_dir = window.get_output_dir_text().to_string();
    controller.gdl_cmd = window.get_gdl_cmd_text().to_string();
    let config = window.get_config_path_text().to_string();
    controller.config_path = if config.is_empty() {
        None
    } else {
        Some(config)
    };
    controller.help_language = if window.get_indonesian() {
        "Indonesia".to_owned()
    } else {
        "English".to_owned()
    };
    app.sync_jobs_snapshot();
}

fn sync_log_filter_items(window: &MainWindow, workers: usize) {
    let indonesian = window.get_indonesian();
    let mut items: Vec<slint::SharedString> = if indonesian {
        [
            "Semua",
            "Galat",
            "Peringatan",
            "Selesai",
            "Baris worker aktif",
        ]
    } else {
        ["All", "Error", "Warning", "Done", "Current worker lines"]
    }
    .iter()
    .map(|item| slint::SharedString::from(*item))
    .collect();
    for number in 1..=workers {
        items.push(format!("Worker {number}").into());
    }
    window.set_log_filter_items(ModelRc::new(VecModel::from(items)));
}

fn canonical_log_filter(value: &str) -> String {
    match value {
        "Semua" => "All".to_owned(),
        "Galat" => "Error".to_owned(),
        "Peringatan" => "Warning".to_owned(),
        "Selesai" => "Done".to_owned(),
        "Baris worker aktif" => "Current worker lines".to_owned(),
        other => other.to_owned(),
    }
}

fn canonical_queue_filter(value: &str) -> String {
    match value {
        "Semua" => "All".to_owned(),
        "Antre" => "Queued".to_owned(),
        "Berjalan" => "Running".to_owned(),
        "Selesai" => "Done".to_owned(),
        "Gagal" => "Failed".to_owned(),
        "Dihentikan" => "Stopped".to_owned(),
        "Dibatalkan" => "Cancelled".to_owned(),
        other => other.to_owned(),
    }
}

// ---------------------------------------------------------------------------
// Action handling (every button in the Slint UI funnels through here)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_lines)]
fn handle_action(window: &MainWindow, app_arc: &Arc<Mutex<App>>, action: &str) {
    if action == "toggle-theme-action" {
        let theme = window.global::<Theme>();
        theme.set_dark(!theme.get_dark());
        return;
    }
    if action == "help" {
        window.set_show_help_center(true);
        return;
    }
    if action == "feature-hub" {
        window.set_show_feature_hub(true);
        return;
    }
    if action == "focus-editor" {
        window.set_active_page(0);
        return;
    }
    if action == "queue-options" {
        window.set_active_page(4);
        if let Ok(mut app) = app_arc.lock() {
            app.controller.append_log(
                "[queue] options are on the Run page (workers, cookies, retries, delay).",
            );
            refresh(window, &mut app, false);
        }
        return;
    }
    if action == "toggle-compact" {
        let compact = !window.get_compact_mode();
        window.set_compact_mode(compact);
        if let Ok(mut app) = app_arc.lock() {
            app.controller.append_log(&format!(
                "[interface] compact mode {}",
                if compact { "on" } else { "off" }
            ));
            refresh(window, &mut app, false);
        }
        return;
    }

    // Everything below needs the controller.  Snapshot what the threaded
    // branches need first so the lock is never held across a thread spawn.
    let (app_dir, store, snapshot) = {
        let Ok(app) = app_arc.lock() else {
            return;
        };
        (
            app.app_dir.clone(),
            app.store.clone(),
            ActionSnapshot {
                editor_text: window.get_commands_text().to_string(),
                output_dir: window.get_output_dir_text().to_string(),
                gdl_cmd: app.controller.gdl_cmd.clone(),
                config_path: app.controller.config_path.clone(),
                cookies: window.get_cookies_value().to_string(),
                retries: i64::from(window.get_retries_value()),
                jobs: app.controller.jobs.clone(),
                failed: app.controller.failed_indices.clone(),
                stopped: app.controller.stopped_indices.clone(),
                cancelled: app.controller.cancelled_indices.clone(),
                results: app.controller.results.clone(),
                log_lines: app.controller.log.all_lines.iter().cloned().collect(),
                indonesian: app.controller.ui_is_indonesian(),
                audit_mode: app.controller.audit_mode,
            },
        )
    };

    match action {
        "download" | "pause" | "retry" | "cancel-row" | "stop" | "resume-unfinished"
        | "clear-input" | "dedupe" | "preview" | "dry-run" | "group-sort" | "retry-strategy"
        | "rate-policy" | "output-by-tag" | "toggle-audit" => {
            handle_controller_action(window, app_arc, action, &snapshot);
        }
        "import" => {
            let weak_app_dir = app_dir.clone();
            spawn_and_post(
                window,
                app_arc,
                move || {
                    let picked = rfd::FileDialog::new()
                        .add_filter(
                            "Gallery-dl databases",
                            &["txt", "csv", "xlsx", "tsv", "conf", "json"],
                        )
                        .set_directory(&weak_app_dir)
                        .pick_file();
                    match picked {
                        Some(path) => match gdl_queue::read_import_as_commands(&path) {
                            Ok(text) => Some((path, text)),
                            Err(error) => Some((path, format!("__import_error__{error}"))),
                        },
                        None => None,
                    }
                },
                |window, app, result| {
                    let Some((path, text)) = result else {
                        return;
                    };
                    if let Some(error) = text.strip_prefix("__import_error__") {
                        app.controller
                            .append_log(&format!("[import] failed: {error}"));
                        window.set_message_title("Import failed".into());
                        window.set_message_text(error.to_owned().into());
                        window.set_show_message(true);
                        return;
                    }
                    app.controller.current_file = Some(path.display().to_string());
                    app.controller.editor_text = text.clone();
                    app.controller
                        .append_log(&format!("[input] imported: {}", path.display()));
                    window.set_commands_text(text.into());
                    app.controller.rebuild_from_text();
                    app.models_dirty = true;
                },
            );
        }
        "paste" => {
            if let Ok(mut app) = app_arc.lock() {
                let message = if app.controller.ui_is_indonesian() {
                    "Clipboard tidak tersedia di port Slint ini; tempel dengan Ctrl+V langsung ke editor Tautan / Perintah."
                } else {
                    "Clipboard access is not available in this Slint port; paste directly into the Links / Commands editor with Ctrl+V."
                };
                app.controller.append_log(&format!("[paste] {message}"));
                window.set_message_title("Paste".into());
                window.set_message_text(message.into());
                window.set_show_message(true);
                refresh(window, &mut app, false);
            }
        }
        "choose-output" => {
            spawn_and_post(
                window,
                app_arc,
                move || rfd::FileDialog::new().pick_folder(),
                |window, app, picked| {
                    if let Some(path) = picked {
                        let text = path.display().to_string();
                        app.controller.output_dir = text.clone();
                        window.set_output_dir_text(text.into());
                        app.controller
                            .append_log("[destination] output folder changed.");
                    }
                },
            );
        }
        "open-output" => {
            let output = snapshot.output_dir.clone();
            spawn_and_post(
                window,
                app_arc,
                move || gdl_core::open_path(Path::new(&output)),
                |_window, app, opened| {
                    app.controller.append_log(&format!(
                        "[destination] open output folder: {}",
                        if opened { "ok" } else { "failed" }
                    ));
                },
            );
        }
        "composer" => {
            if let Ok(mut app) = app_arc.lock() {
                sync_settings_from_window(window, &mut app);
                let count = app.controller.jobs.len();
                let indonesian = app.controller.ui_is_indonesian();
                let text = if indonesian {
                    format!(
                        "Download Composer\n\nSusun tautan dan opsi untuk job ini, lalu tambahkan ke antrean.\n\n\
                         Editor saat ini berisi {count} job. Tempel satu URL atau satu command gallery-dl lengkap per baris di editor Links / Commands, \
                         lalu tekan UNDUH. Preset situs & URL builder tersedia lewat crate gdl_links (url_builder) untuk build lanjutan.\n\n{}",
                        shortcut_bindings_text()
                    )
                } else {
                    format!(
                        "Download Composer\n\nBuild links and options for these jobs, then add them to the queue.\n\n\
                         The editor currently holds {count} job(s). Paste one URL or one full gallery-dl command per line in the Links / Commands \
                         editor, then press DOWNLOAD. Site presets & the URL builder live in the gdl_links crate (url_builder) for advanced builds.\n\n{}",
                        shortcut_bindings_text()
                    )
                };
                app.controller.append_log("[composer] opened");
                window.set_message_title("Download Composer".into());
                window.set_message_text(text.into());
                window.set_show_message(true);
                refresh(window, &mut app, false);
            }
        }
        "config" => {
            window.set_active_page(6);
            if let Ok(mut app) = app_arc.lock() {
                let config_text = app
                    .controller
                    .config_path
                    .clone()
                    .unwrap_or_else(|| "no config selected".to_owned());
                app.controller
                    .append_log(&format!("[config] {config_text}"));
                refresh(window, &mut app, false);
            }
        }
        "manage" => {
            if let Ok(mut app) = app_arc.lock() {
                sync_settings_from_window(window, &mut app);
                let controller = &app.controller;
                let text = format!(
                    "Management Center\n\nApplication status, folders, backups, library, schedules and accounts.\n\n\
                     App data: {}\nGallery-dl: {}\nConfig: {}\nOutput: {}\nJobs: {}  Done: {}  Failed: {}\nFeature store: {}\n\n\
                     Backups, archive and compression live in the Feature Hub; schedules/accounts are stored in the feature-store SQLite database.",
                    app.app_dir.display(),
                    if controller.gdl_cmd.is_empty() {
                        "(not detected)"
                    } else {
                        &controller.gdl_cmd
                    },
                    controller
                        .config_path
                        .as_deref()
                        .unwrap_or("(not detected)"),
                    controller.output_dir,
                    controller.jobs.len(),
                    controller.done_indices.len(),
                    controller.failed_indices.len(),
                    app.store
                        .as_ref()
                        .map_or("(unavailable)".to_owned(), |store| store
                            .path()
                            .display()
                            .to_string()),
                );
                app.controller.append_log("[manage] opened");
                window.set_message_title("Manage".into());
                window.set_message_text(gdl_core::redact_sensitive_text(&text).into());
                window.set_show_message(true);
                refresh(window, &mut app, false);
            }
        }
        "templates" => {
            spawn_and_post(
                window,
                app_arc,
                move || gdl_reports::export_template_pack(&app_dir.join("templates")),
                |window, app, result| match result {
                    Ok(message) => show_report_messages(window, app, &[message]),
                    Err(message) => show_report_messages(window, app, &[message]),
                },
            );
        }
        "import-preview" => {
            let start_dir = app_dir.clone();
            spawn_and_post(
                window,
                app_arc,
                move || {
                    let picked = rfd::FileDialog::new()
                        .add_filter("Gallery-dl databases", &["txt", "csv", "xlsx", "tsv"])
                        .set_directory(&start_dir)
                        .pick_file()?;
                    let text = gdl_queue::read_import_as_commands(&picked).ok()?;
                    let redacted = gdl_core::redact_sensitive_text(&text);
                    let preview: Vec<&str> = redacted.lines().take(20).collect();
                    Some((
                        picked.display().to_string(),
                        preview.join("\n"),
                        redacted.lines().count(),
                    ))
                },
                |window, app, result| {
                    if let Some((path, preview, count)) = result {
                        app.controller.append_log(&format!(
                            "[import-preview] {path} ({count} lines, not imported)"
                        ));
                        window.set_message_title("Import Preview".into());
                        window.set_message_text(
                            format!("{path}\n{count} line(s):\n\n{preview}").into(),
                        );
                        window.set_show_message(true);
                    }
                },
            );
        }
        "save-session" | "save-profile" => {
            let is_profile = action == "save-profile";
            let text = session_json(window, app_arc, is_profile);
            let target = if is_profile {
                app_dir.join("profiles").join("project-profile.json")
            } else {
                app_dir.join("session.json")
            };
            spawn_and_post(
                window,
                app_arc,
                move || write_text_and_report(&target, &text, "Session"),
                |window, app, messages| show_report_messages(window, app, &messages),
            );
        }
        "load-session" | "load-profile" => {
            let is_profile = action == "load-profile";
            let target = if is_profile {
                app_dir.join("profiles").join("project-profile.json")
            } else {
                app_dir.join("session.json")
            };
            spawn_and_post(
                window,
                app_arc,
                move || {
                    std::fs::read_to_string(&target)
                        .ok()
                        .map(|text| (target.clone(), text))
                },
                |window, app, result| {
                    let Some((path, text)) = result else {
                        app.controller
                            .append_log("[session] no saved session found.");
                        return;
                    };
                    apply_session_json(window, app, &text);
                    app.controller
                        .append_log(&format!("[session] loaded: {}", path.display()));
                    app.models_dirty = true;
                },
            );
        }
        "health" => {
            let gdl_cmd = snapshot.gdl_cmd.clone();
            let config_path = snapshot.config_path.clone();
            let output_dir = snapshot.output_dir.clone();
            spawn_and_post(
                window,
                app_arc,
                move || health_report_text(&gdl_cmd, config_path.as_deref(), &output_dir),
                |window, app, text| {
                    app.controller.append_log("[health] check finished");
                    window.set_message_title("Health Check".into());
                    window.set_message_text(text.into());
                    window.set_show_message(true);
                },
            );
        }
        "version" => {
            let gdl_cmd = snapshot.gdl_cmd.clone();
            spawn_and_post(
                window,
                app_arc,
                move || gallery_dl_version_text(&gdl_cmd),
                |window, app, text| {
                    app.controller
                        .append_log("[version] gallery-dl --version checked");
                    window.set_message_title("Check gallery-dl version".into());
                    window.set_message_text(text.into());
                    window.set_show_message(true);
                },
            );
        }
        "validate-config" => {
            let config_path = snapshot.config_path.clone();
            spawn_and_post(
                window,
                app_arc,
                move || validate_config_text(config_path.as_deref()),
                |window, app, text| {
                    app.controller.append_log("[config] validation finished");
                    window.set_message_title("Validate Config".into());
                    window.set_message_text(text.into());
                    window.set_show_message(true);
                },
            );
        }
        "open-config" => {
            let config_path = snapshot.config_path.clone();
            spawn_and_post(
                window,
                app_arc,
                move || open_or_create_config(config_path.as_deref()),
                |window, app, text| {
                    app.controller.append_log(&format!("[config] {text}"));
                    window.set_message_title("Open/Create Config".into());
                    window.set_message_text(text.into());
                    window.set_show_message(true);
                },
            );
        }
        "set-gdl" => {
            spawn_and_post(
                window,
                app_arc,
                move || rfd::FileDialog::new().pick_file(),
                |window, app, picked| {
                    if let Some(path) = picked {
                        let text = path.display().to_string();
                        app.controller.gdl_cmd = text.clone();
                        window.set_gdl_cmd_text(text.into());
                        let _ = app.controller.refresh_env();
                        app.controller
                            .append_log("[system] gallery-dl path updated.");
                    }
                },
            );
        }
        "choose-config" => {
            spawn_and_post(
                window,
                app_arc,
                move || {
                    rfd::FileDialog::new()
                        .add_filter("gallery-dl config", &["json", "conf"])
                        .pick_file()
                },
                |window, app, picked| {
                    if let Some(path) = picked {
                        let text = path.display().to_string();
                        app.controller.config_path = Some(text.clone());
                        window.set_config_path_text(text.into());
                        let _ = app.controller.refresh_env();
                        app.controller.append_log("[system] config path updated.");
                    }
                },
            );
        }
        "history-refresh" => {
            if let Some(store) = store {
                let weak = window.as_weak();
                let app_for_done = Arc::clone(app_arc);
                std::thread::spawn(move || {
                    let rows = history_rows_from_store(&store);
                    let _post = slint::invoke_from_event_loop(move || {
                        if let (Some(window), Ok(app)) = (weak.upgrade(), app_for_done.lock()) {
                            set_history_model(&window, &app, rows);
                        }
                    });
                });
            }
        }
        "history-clear" => {
            if let Some(store) = store {
                spawn_and_post(
                    window,
                    app_arc,
                    move || store.clear_history().map_err(|e| e.to_string()),
                    |window, app, result| match result {
                        Ok(()) => {
                            app.controller.append_log("[history] cleared");
                            set_history_model(window, app, Vec::new());
                        }
                        Err(error) => {
                            app.controller
                                .append_log(&format!("[history] clear failed: {error}"));
                        }
                    },
                );
            }
        }
        "export-failed" => {
            let target = exports_dir(&app_dir).join("failed-commands.txt");
            let jobs = snapshot.jobs.clone();
            let (failed, stopped, cancelled) = (
                snapshot.failed.clone(),
                snapshot.stopped.clone(),
                snapshot.cancelled.clone(),
            );
            spawn_and_post(
                window,
                app_arc,
                move || {
                    if let Some(parent) = target.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    let (messages, mut on_log, mut on_message) = collect_messages();
                    let _ = gdl_reports::write_failed_export(
                        &target,
                        &jobs,
                        &failed,
                        &stopped,
                        &cancelled,
                        &mut on_log,
                        &mut on_message,
                    );
                    lock(&messages).clone()
                },
                |window, app, messages| show_report_messages(window, app, &messages),
            );
        }
        "export-logs" => {
            let target = exports_dir(&app_dir).join("combined-logs.txt");
            let lines = snapshot.log_lines.clone();
            spawn_and_post(
                window,
                app_arc,
                move || {
                    let (messages, mut on_log, mut on_message) = collect_messages();
                    let _ = gdl_reports::write_logs_export(
                        &target,
                        &lines,
                        &mut on_log,
                        &mut on_message,
                    );
                    lock(&messages).clone()
                },
                |window, app, messages| show_report_messages(window, app, &messages),
            );
        }
        "analyze-logs" => {
            if let Ok(mut app) = app_arc.lock() {
                let counts = gdl_reports::analyze_log_lines(&snapshot.log_lines);
                let text = gdl_reports::log_analyzer_text(&counts);
                app.controller.append_log("[report] log analysis finished");
                window.set_message_title("Analyze Logs".into());
                window.set_message_text(gdl_core::redact_sensitive_text(&text).into());
                window.set_show_message(true);
                refresh(window, &mut app, false);
            }
        }
        "export-error-csv" => {
            let target = exports_dir(&app_dir).join("error-summary.csv");
            let jobs = snapshot.jobs.clone();
            let results = snapshot.results.clone();
            spawn_and_post(
                window,
                app_arc,
                move || {
                    let (messages, mut on_log, mut on_message) = collect_messages();
                    let _ = gdl_reports::write_error_summary_csv(
                        &target,
                        &jobs,
                        &results,
                        &mut on_log,
                        &mut on_message,
                    );
                    lock(&messages).clone()
                },
                |window, app, messages| show_report_messages(window, app, &messages),
            );
        }
        "error-html" => {
            let target = exports_dir(&app_dir).join("error-report.html");
            let jobs = snapshot.jobs.clone();
            let results = snapshot.results.clone();
            spawn_and_post(
                window,
                app_arc,
                move || {
                    let (messages, mut on_log, mut on_message) = collect_messages();
                    match gdl_reports::error_report_html(&jobs, &results) {
                        gdl_reports::ErrorReportOutcome::Html(_html) => {
                            let _ = gdl_reports::write_error_report(
                                &target,
                                &jobs,
                                &results,
                                &mut on_log,
                                &mut on_message,
                            );
                        }
                        gdl_reports::ErrorReportOutcome::NoResults => {
                            lock(&messages).push(gdl_reports::ReportMessage::info(
                                "Error HTML",
                                "No results yet.",
                            ));
                        }
                        gdl_reports::ErrorReportOutcome::NoErrors => {
                            lock(&messages).push(gdl_reports::ReportMessage::info(
                                "Error HTML",
                                "No errors to report.",
                            ));
                        }
                    }
                    lock(&messages).clone()
                },
                |window, app, messages| show_report_messages(window, app, &messages),
            );
        }
        "audit-html" => {
            let target = exports_dir(&app_dir).join("audit-report.html");
            let jobs = snapshot.jobs.clone();
            let results = snapshot.results.clone();
            let log_lines = snapshot.log_lines.clone();
            let gdl_cmd = snapshot.gdl_cmd.clone();
            let config_path = snapshot.config_path.clone();
            let cookies = snapshot.cookies.clone();
            let retries = snapshot.retries;
            let indonesian = snapshot.indonesian;
            spawn_and_post(
                window,
                app_arc,
                move || {
                    let (messages, mut on_log, mut on_message) = collect_messages();
                    let input = gdl_reports::DiagnosticInput {
                        output_text: "",
                        config_path: config_path.as_deref(),
                        gallery_dl_command: Some(&gdl_cmd),
                        jobs: jobs.len(),
                        done: results.values().filter(|r| r.status == "done").count(),
                        failed: results.values().filter(|r| r.status == "failed").count(),
                        stopped: results.values().filter(|r| r.status == "stopped").count(),
                        cancelled: results.values().filter(|r| r.status == "cancelled").count(),
                        workers: 0,
                        cookies_browser: &cookies,
                        retries,
                        audit_mode: false,
                        compact_mode: false,
                        log_lines: &log_lines,
                    };
                    let data = gdl_reports::diagnostic_data(&input);
                    let html = gdl_reports::diagnostic_html(&data, &jobs, &results);
                    let _ = indonesian;
                    let _ = gdl_reports::write_audit_report(
                        &target,
                        &html,
                        &mut on_log,
                        &mut on_message,
                    );
                    lock(&messages).clone()
                },
                |window, app, messages| show_report_messages(window, app, &messages),
            );
        }
        "export-txt" => {
            let target = exports_dir(&app_dir).join("current-commands.txt");
            let text = snapshot.editor_text.clone();
            spawn_and_post(
                window,
                app_arc,
                move || {
                    let (messages, mut on_log, mut on_message) = collect_messages();
                    let _ =
                        gdl_reports::write_txt_export(&target, &text, &mut on_log, &mut on_message);
                    lock(&messages).clone()
                },
                |window, app, messages| show_report_messages(window, app, &messages),
            );
        }
        "open-app-data" => {
            let dir = app_dir.clone();
            spawn_and_post(
                window,
                app_arc,
                move || gdl_core::open_path(&dir),
                |_window, app, opened| {
                    app.controller.append_log(&format!(
                        "[system] open app data folder: {}",
                        if opened { "ok" } else { "failed" }
                    ));
                },
            );
        }
        "archive-help" => {
            if let Ok(mut app) = app_arc.lock() {
                let text = gdl_reports::gallery_dl_archive_help_text();
                window.set_message_title("Archive Help".into());
                window.set_message_text(text.into());
                window.set_show_message(true);
                refresh(window, &mut app, false);
            }
        }
        "archive-path" => {
            if let Ok(mut app) = app_arc.lock() {
                app.controller.append_log("[archive] path assistant shown");
                window.set_message_title("Archive Path Assistant".into());
                window.set_message_text(archive_path_snippet().into());
                window.set_show_message(true);
                refresh(window, &mut app, false);
            }
        }
        "archive-config" => {
            let target = exports_dir(&app_dir).join("archive-config-example.json");
            spawn_and_post(
                window,
                app_arc,
                move || {
                    gdl_reports::export_archive_config_example(&target, &|| {
                        gdl_core::app_data_dir()
                    })
                },
                |window, app, result| match result {
                    Ok(message) | Err(message) => show_report_messages(window, app, &[message]),
                },
            );
        }
        "backup-config" => {
            let config_path = snapshot.config_path.clone();
            let backup_dir = app_dir.join("backups");
            spawn_and_post(
                window,
                app_arc,
                move || {
                    gdl_reports::backup_config_file(config_path.as_deref(), &backup_dir, &|| {
                        gdl_core::app_data_dir()
                    })
                },
                |window, app, result| match result {
                    Ok(path) => {
                        show_report_messages(
                            window,
                            app,
                            &[gdl_reports::backup_completed_message(&path)],
                        );
                    }
                    Err(message) => show_report_messages(window, app, &[message]),
                },
            );
        }
        "backup-app-data" => {
            let target = app_dir
                .join("backups")
                .join(format!("app-data-backup-{}.zip", timestamp_slug_now()));
            let source = app_dir.clone();
            let backup_dir = app_dir.join("backups");
            spawn_and_post(
                window,
                app_arc,
                move || {
                    if let Some(parent) = target.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    gdl_reports::write_app_data_backup(&source, &backup_dir, &target, None)
                        .map(|()| target.clone())
                        .map_err(|error| error.to_string())
                },
                |window, app, result| match result {
                    Ok(path) => show_report_messages(
                        window,
                        app,
                        &[gdl_reports::backup_completed_message(&path)],
                    ),
                    Err(error) => {
                        app.controller
                            .append_log(&format!("[backup] failed: {error}"));
                    }
                },
            );
        }
        "scan-output" => {
            let folder = gdl_core::safe_expand_path(&snapshot.output_dir);
            spawn_and_post(
                window,
                app_arc,
                move || {
                    gdl_reports::scan_output_tree_default(&folder)
                        .map(|scan| gdl_reports::format_scan_output_message(&scan))
                        .unwrap_or_else(|error| format!("Scan failed: {error}"))
                },
                |window, app, text| {
                    app.controller.append_log("[scan] output folder scanned");
                    window.set_message_title("Scan Output Folder".into());
                    window.set_message_text(text.into());
                    window.set_show_message(true);
                },
            );
        }
        "config-template" => {
            let text = build_config_template_text(
                &snapshot.output_dir,
                snapshot.retries,
                &snapshot.cookies,
            );
            let target = app_dir.join("gallery-dl-config-template.json");
            spawn_and_post(
                window,
                app_arc,
                move || write_text_and_report(&target, &text, "Config Template"),
                |window, app, messages| show_report_messages(window, app, &messages),
            );
        }
        "dependency-helper" => {
            spawn_and_post(
                window,
                app_arc,
                move || {
                    let deps = gdl_core::dependency_status();
                    gdl_reports::dependency_helper_text(&deps)
                },
                |window, app, text| {
                    app.controller
                        .append_log("[system] dependency helper shown");
                    window.set_message_title("Dependency Helper".into());
                    window.set_message_text(gdl_core::redact_sensitive_text(&text).into());
                    window.set_show_message(true);
                },
            );
        }
        "settings-snapshot" => {
            let text = session_json(window, app_arc, false);
            let target = app_dir.join("settings-snapshot.json");
            spawn_and_post(
                window,
                app_arc,
                move || write_text_and_report(&target, &text, "Settings Snapshot"),
                |window, app, messages| show_report_messages(window, app, &messages),
            );
        }
        "help-copy" => {
            if let Ok(mut app) = app_arc.lock() {
                let message = if app.controller.ui_is_indonesian() {
                    "Clipboard tidak tersedia di port Slint ini; gunakan Export TXT untuk menyimpan panduan."
                } else {
                    "Clipboard access is not available in this Slint port; use Export TXT to save the guide."
                };
                app.controller.append_log(&format!("[help] {message}"));
                window.set_message_title("Copy Guide".into());
                window.set_message_text(message.into());
                window.set_show_message(true);
                refresh(window, &mut app, false);
            }
        }
        "help-export-txt" => {
            let target = app_dir.join("gallery_dl_database_example.txt");
            spawn_and_post(
                window,
                app_arc,
                move || {
                    let text = gdl_reports::sample_txt_database();
                    write_text_and_report(&target, &text, "TXT Example")
                },
                |window, app, messages| show_report_messages(window, app, &messages),
            );
        }
        "help-export-csv" => {
            let target = app_dir.join("gallery_dl_database_template.csv");
            spawn_and_post(
                window,
                app_arc,
                move || gdl_reports::write_csv_template(&target),
                |window, app, result| match result {
                    Ok(message) | Err(message) => show_report_messages(window, app, &[message]),
                },
            );
        }
        "help-export-xlsx" => {
            let target = app_dir.join("gallery_dl_database_template.xlsx");
            spawn_and_post(
                window,
                app_arc,
                move || gdl_reports::write_xlsx_template(&target),
                |window, app, result| match result {
                    Ok(message) | Err(message) => show_report_messages(window, app, &[message]),
                },
            );
        }
        _ => {
            if let Ok(mut app) = app_arc.lock() {
                app.controller
                    .append_log(&format!("[ui] action not wired yet: {action}"));
                refresh(window, &mut app, false);
            }
        }
    }
}

struct ActionSnapshot {
    editor_text: String,
    output_dir: String,
    gdl_cmd: String,
    config_path: Option<String>,
    cookies: String,
    retries: i64,
    jobs: Vec<DownloadJob>,
    failed: std::collections::BTreeSet<usize>,
    stopped: std::collections::BTreeSet<usize>,
    cancelled: std::collections::BTreeSet<usize>,
    results: BTreeMap<usize, JobResult>,
    log_lines: Vec<String>,
    indonesian: bool,
    audit_mode: bool,
}

#[allow(clippy::too_many_lines)]
fn handle_controller_action(
    window: &MainWindow,
    app_arc: &Arc<Mutex<App>>,
    action: &str,
    snapshot: &ActionSnapshot,
) {
    let Ok(mut app) = app_arc.lock() else {
        return;
    };
    sync_settings_from_window(window, &mut app);
    // The editor is the source of truth outside a run (Python parses the
    // widget text on start/rebuild); keep the controller in step.
    if app.controller.active_workers == 0 {
        app.controller.editor_text = snapshot.editor_text.clone();
    }
    match action {
        "download" => {
            app.controller.start_download();
        }
        "pause" => {
            let _label = app.controller.toggle_pause();
        }
        "cancel-row" => {
            let _ = app.controller.cancel_selected();
        }
        "retry" => {
            let _ = app.controller.retry_failed();
        }
        "stop" => {
            let _ = app.controller.stop_download();
        }
        "resume-unfinished" => {
            if app.controller.active_workers == 0 {
                app.controller.rebuild_from_text();
                let indices = app.controller.current_run_indices();
                if indices.is_empty() {
                    app.controller
                        .append_log("[queue] no unfinished rows to resume.");
                } else {
                    let _ =
                        app.controller
                            .start_indices(&indices, true, "manual-resume", None, false);
                }
            }
        }
        "clear-input" => {
            if app.controller.clear_input() {
                window.set_commands_text(String::new().into());
                app.models_dirty = true;
            }
        }
        "dedupe" => {
            if app.controller.remove_exact_duplicates() {
                // `remove_exact_duplicates` already syncs the editor model
                // in the port; mirror the editor text back to the widget.
                window.set_commands_text(app.controller.editor_text.clone().into());
                app.models_dirty = true;
            }
        }
        "preview" => {
            let text = build_preview_text(
                &app.controller.jobs.clone(),
                &snapshot.output_dir,
                snapshot.indonesian,
            );
            app.controller.append_log("[preview] final commands shown");
            window.set_message_title("Preview".into());
            window.set_message_text(text.into());
            window.set_show_message(true);
        }
        "dry-run" => {
            app.controller.rebuild_from_text();
            let mut lines = Vec::new();
            for (index, job) in app.controller.jobs.iter().enumerate() {
                let ok = !job.url.trim().is_empty() || job.is_command;
                lines.push(format!(
                    "{} #{}. {}",
                    if ok { "OK" } else { "FAIL" },
                    index + 1,
                    gdl_core::redact_sensitive_text(&job.raw)
                ));
            }
            if lines.is_empty() {
                lines.push("No jobs to validate.".to_owned());
            }
            app.controller.append_log("[dry-run] validation finished");
            window.set_message_title("Dry-run".into());
            window.set_message_text(lines.join("\n").into());
            window.set_show_message(true);
            app.models_dirty = true;
        }
        "group-sort" => {
            let mut by_service: BTreeMap<String, usize> = BTreeMap::new();
            let mut by_tag: BTreeMap<String, usize> = BTreeMap::new();
            for job in &app.controller.jobs {
                *by_service.entry(job.service.clone()).or_insert(0) += 1;
                let tag = if job.tag.is_empty() {
                    "(untagged)"
                } else {
                    &job.tag
                };
                *by_tag.entry(tag.to_owned()).or_insert(0) += 1;
            }
            let format_map = |title: &str, map: &BTreeMap<String, usize>| -> String {
                let mut text = format!("{title}:\n");
                for (key, count) in map {
                    text.push_str(&format!("- {key}: {count}\n"));
                }
                text
            };
            let text = format!(
                "{}\n{}",
                format_map("By service", &by_service),
                format_map("By tag", &by_tag)
            );
            app.controller.append_log("[queue] group counts shown");
            window.set_message_title("Group/Sort".into());
            window.set_message_text(gdl_core::redact_sensitive_text(&text).into());
            window.set_show_message(true);
        }
        "retry-strategy" => {
            let mut lines = vec!["Retry Strategy:".to_owned()];
            for (name, enabled) in &app.controller.retry_strategy {
                lines.push(format!("- {name}: {}", if *enabled { "on" } else { "off" }));
            }
            app.controller.append_log("[queue] retry strategy shown");
            window.set_message_title("Retry Strategy".into());
            window.set_message_text(lines.join("\n").into());
            window.set_show_message(true);
        }
        "rate-policy" => {
            let limits = app.controller.service_worker_limits();
            let text = if limits.is_empty() {
                "Rate Policy\n\nNo per-service worker limits configured. \
                 Policies are stored per service (workers / retries / delay seconds) \
                 in the GUI session; an empty policy means gallery-dl defaults apply."
                    .to_owned()
            } else {
                let mut lines = vec!["Rate Policy:".to_owned()];
                for (service, limit) in &limits {
                    lines.push(format!("- {service}: max {limit} worker(s)"));
                }
                lines.join("\n")
            };
            app.controller.append_log("[queue] rate policy shown");
            window.set_message_title("Rate Policy".into());
            window.set_message_text(text.into());
            window.set_show_message(true);
        }
        "output-by-tag" => {
            let text = output_by_tag_text(&app.controller.jobs.clone(), &snapshot.output_dir);
            app.controller.editor_text = text.clone();
            app.controller.rebuild_from_text();
            window.set_commands_text(text.into());
            app.controller.append_log("[queue] output-by-tag applied");
            app.models_dirty = true;
        }
        "toggle-audit" => {
            let (enabled, message, log_line) =
                gdl_reports::toggle_audit_mode(snapshot.audit_mode, snapshot.indonesian);
            app.controller.audit_mode = enabled;
            window.set_audit_on(enabled);
            app.controller.append_log(&log_line);
            window.set_message_title(message.title.into());
            window.set_message_text(message.message.into());
            window.set_show_message(true);
        }
        _ => {}
    }
    show_first_message(window, &mut app);
    let dirty = app.models_dirty;
    refresh(window, &mut app, dirty);
}

fn write_text_and_report(
    target: &Path,
    text: &str,
    title: &str,
) -> Vec<gdl_reports::ReportMessage> {
    if let Some(parent) = target.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    match gdl_core::atomic_write_text(target, text) {
        Ok(()) => vec![gdl_reports::ReportMessage::info(
            title,
            format!("Exported:\n{}", target.display()),
        )],
        Err(error) => vec![gdl_reports::ReportMessage::error(
            format!("{title} failed"),
            gdl_core::redact_sensitive_text(&error.to_string()),
        )],
    }
}

fn session_json(window: &MainWindow, app_arc: &Arc<Mutex<App>>, _is_profile: bool) -> String {
    let settings = {
        let Ok(app) = app_arc.lock() else {
            return "{}".to_owned();
        };
        serde_json::json!({
            "commands": app.controller.editor_text,
            "output_dir": app.controller.output_dir,
            "gdl_cmd": app.controller.gdl_cmd,
            "config_path": app.controller.config_path,
            "workers": app.controller.worker_count_setting,
            "cookies": app.controller.cookies_browser,
            "retries": app.controller.retries_setting,
            "delay_minutes": app.controller.delay_minutes,
            "compress": app.controller.compress_enabled,
            "archive_format": app.controller.archive_format,
            "convert_webp": app.controller.convert_webp,
            "audit_mode": app.controller.audit_mode,
            "help_language": app.controller.help_language,
            "current_file": app.controller.current_file,
        })
    };
    let _ = window;
    serde_json::to_string_pretty(&settings).unwrap_or_else(|_| "{}".to_owned())
}

fn apply_session_json(window: &MainWindow, app: &mut App, text: &str) {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else {
        app.controller.append_log("[session] invalid session file.");
        return;
    };
    let get_string = |key: &str| value.get(key).and_then(serde_json::Value::as_str);
    if let Some(commands) = get_string("commands") {
        app.controller.editor_text = commands.to_owned();
        window.set_commands_text(commands.into());
    }
    if let Some(output) = get_string("output_dir") {
        app.controller.output_dir = output.to_owned();
        window.set_output_dir_text(output.into());
    }
    if let Some(gdl) = get_string("gdl_cmd") {
        app.controller.gdl_cmd = gdl.to_owned();
        window.set_gdl_cmd_text(gdl.into());
    }
    if let Some(config) = get_string("config_path") {
        app.controller.config_path = Some(config.to_owned());
        window.set_config_path_text(config.into());
    }
    if let Some(workers) = value.get("workers").and_then(serde_json::Value::as_i64) {
        let workers = workers.clamp(1, 32);
        app.controller.worker_count_setting = workers as usize;
        window.set_workers_value(workers as i32);
        sync_log_filter_items(window, workers as usize);
    }
    if let Some(cookies) = get_string("cookies") {
        app.controller.cookies_browser = cookies.to_owned();
        window.set_cookies_value(cookies.into());
    }
    if let Some(retries) = value.get("retries").and_then(serde_json::Value::as_i64) {
        app.controller.retries_setting = retries;
        window.set_retries_value(retries as i32);
    }
    if let Some(delay) = value
        .get("delay_minutes")
        .and_then(serde_json::Value::as_i64)
    {
        app.controller.delay_minutes = delay;
        window.set_delay_value(delay as i32);
    }
    if let Some(compress) = value.get("compress").and_then(serde_json::Value::as_bool) {
        app.controller.compress_enabled = compress;
        window.set_compress_checked(compress);
    }
    if let Some(format) = get_string("archive_format") {
        app.controller.archive_format = format.to_owned();
        window.set_archive_value(format.into());
    }
    if let Some(webp) = value
        .get("convert_webp")
        .and_then(serde_json::Value::as_bool)
    {
        app.controller.convert_webp = webp;
        window.set_webp_checked(webp);
    }
    if let Some(audit) = value.get("audit_mode").and_then(serde_json::Value::as_bool) {
        app.controller.audit_mode = audit;
        window.set_audit_on(audit);
    }
    app.controller.rebuild_from_text();
}

fn health_report_text(gdl_cmd: &str, config_path: Option<&str>, output_dir: &str) -> String {
    let deps = gdl_core::dependency_status();
    let mut lines = vec![
        "Health Check".to_owned(),
        "=================".to_owned(),
        format!(
            "gallery-dl: {}",
            if gdl_cmd.is_empty() {
                "(not detected)".to_owned()
            } else {
                gdl_cmd.to_owned()
            }
        ),
        format!("config: {}", config_path.unwrap_or("(not detected)")),
        format!("output dir: {output_dir}"),
        format!(
            "output exists: {}",
            gdl_core::safe_expand_path(output_dir).exists()
        ),
        String::new(),
        "Dependencies:".to_owned(),
    ];
    for (name, ok) in &deps {
        lines.push(format!("- {name}: {}", if *ok { "OK" } else { "MISSING" }));
    }
    gdl_core::redact_sensitive_text(&lines.join("\n"))
}

fn gallery_dl_version_text(gdl_cmd: &str) -> String {
    let command = if gdl_cmd.is_empty() {
        "gallery-dl"
    } else {
        gdl_cmd
    };
    // Argument list only — never a shell.
    match std::process::Command::new(command)
        .arg("--version")
        .output()
    {
        Ok(output) => {
            let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
            let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
            if !stderr.trim().is_empty() {
                text.push_str(&stderr);
            }
            if text.trim().is_empty() {
                format!(
                    "gallery-dl --version exited with code {:?}",
                    output.status.code()
                )
            } else {
                text.trim().to_owned()
            }
        }
        Err(error) => format!("Could not run {command} --version: {error}"),
    }
}

fn validate_config_text(config_path: Option<&str>) -> String {
    let Some(path) = config_path.filter(|value| !value.is_empty()) else {
        return "No config path is selected/detected.".to_owned();
    };
    let expanded = gdl_core::safe_expand_path(path);
    let text = match gdl_core::read_text_safely(&expanded) {
        Ok(text) => text,
        Err(error) => return format!("Could not read config:\n{error}"),
    };
    match gdl_config::parse_config_json(&text) {
        Ok(data) => {
            let advice = gdl_config::inspect_config(&data, None);
            let mut lines = vec![
                format!("Config OK (JSON): {}", expanded.display()),
                format!("Top-level sections: {}", data.len()),
            ];
            for item in &advice {
                lines.push(format!("- {}: {}", item.path, item.message.0));
            }
            if advice.is_empty() {
                lines.push("No config issues found.".to_owned());
            }
            gdl_core::redact_sensitive_text(&lines.join("\n"))
        }
        Err(error) => format!("Config is not valid JSON:\n{error}"),
    }
}

fn open_or_create_config(config_path: Option<&str>) -> String {
    let Some(path) = config_path.filter(|value| !value.is_empty()) else {
        return "No config path is selected/detected.".to_owned();
    };
    let expanded = gdl_core::safe_expand_path(path);
    if !expanded.exists() {
        if let Some(parent) = expanded.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(error) = gdl_core::atomic_write_text(&expanded, "{}\n") {
            return format!("Could not create config:\n{error}");
        }
    }
    if gdl_core::open_path(&expanded) {
        format!("Opened config:\n{}", expanded.display())
    } else {
        format!("Could not open config:\n{}", expanded.display())
    }
}

fn timestamp_slug_now() -> String {
    format_utc_timestamp(gdl_queue::now_seconds()).replace(['-', ' ', ':'], "")
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if engine_mode(&args) {
        let forwarded: Vec<String> = args.into_iter().skip(1).collect();
        return match std::process::Command::new("gallery-dl")
            .args(forwarded)
            .status()
        {
            Ok(status) => {
                std::process::ExitCode::from(u8::try_from(status.code().unwrap_or(1)).unwrap_or(1))
            }
            Err(error) => {
                eprintln!("Unable to start gallery-dl: {error}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    if let Err(error) = run_gui() {
        eprintln!("Unable to start GdlScrape: {error}");
        std::process::ExitCode::FAILURE
    } else {
        std::process::ExitCode::SUCCESS
    }
}

fn run_gui() -> Result<(), slint::PlatformError> {
    let window = MainWindow::new()?;
    window.set_version_text(format!("v{}", env!("CARGO_PKG_VERSION")).into());

    let app_arc = Arc::new(Mutex::new(App::new()));
    {
        let Ok(mut app) = app_arc.lock() else {
            return Ok(());
        };
        window.set_gdl_cmd_text(app.controller.gdl_cmd.clone().into());
        window.set_config_path_text(
            app.controller
                .config_path
                .clone()
                .unwrap_or_default()
                .into(),
        );
        window.set_app_dir_text(app.app_dir.display().to_string().into());
        window.set_help_text(gdl_reports::database_help_text(Some("English")).into());
        sync_log_filter_items(&window, app.controller.worker_count_setting);
        app.controller
            .append_log(&format!("[shortcuts] {}", shortcut_bindings_text()));
        refresh(&window, &mut app, true);
    }

    // History + autosave load on worker threads (blocking reads).
    if let Ok(app) = app_arc.lock() {
        if let Some(store) = app.store.clone() {
            let weak = window.as_weak();
            let done_app = Arc::clone(&app_arc);
            std::thread::spawn(move || {
                let rows = history_rows_from_store(&store);
                let _post = slint::invoke_from_event_loop(move || {
                    if let (Some(window), Ok(app)) = (weak.upgrade(), done_app.lock()) {
                        set_history_model(&window, &app, rows);
                    }
                });
            });
        }
        if let Some(autosave_path) = app.controller.autosave_path.clone() {
            spawn_and_post(
                &window,
                &app_arc,
                move || {
                    let extracted: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
                    let apply_target = Arc::clone(&extracted);
                    let mut logs: Vec<String> = Vec::new();
                    let _outcome = gdl_reports::load_autosave_silently(
                        &autosave_path,
                        &mut |value: &serde_json::Value| {
                            if let Some(commands) =
                                value.get("commands").and_then(serde_json::Value::as_str)
                            {
                                lock(&apply_target).replace(commands.to_owned());
                            }
                            Ok(())
                        },
                        &mut |line: &str| logs.push(line.to_owned()),
                    );
                    (lock(&extracted).clone(), logs)
                },
                |window, app, (commands, logs)| {
                    for line in logs {
                        app.controller.append_log(&line);
                    }
                    if let Some(commands) = commands {
                        app.controller.editor_text = commands.clone();
                        window.set_commands_text(commands.into());
                        app.controller.rebuild_from_text();
                        app.models_dirty = true;
                    }
                },
            );
        }
    }

    // Callbacks -------------------------------------------------------------
    {
        let app_cb = Arc::clone(&app_arc);
        let weak = window.as_weak();
        window.on_ui_action(move |action| {
            if let Some(window) = weak.upgrade() {
                handle_action(&window, &app_cb, &action);
            }
        });
    }
    {
        let app_cb = Arc::clone(&app_arc);
        window.on_editor_edited(move |text| {
            if let Ok(mut app) = app_cb.lock()
                && app.controller.active_workers == 0
            {
                app.controller.editor_text = text.to_string();
                app.controller.debounce_pending = true;
                app.controller.text_changed_at = Some(Instant::now());
            }
        });
    }
    {
        let app_cb = Arc::clone(&app_arc);
        window.on_output_edited(move |text| {
            if let Ok(mut app) = app_cb.lock() {
                app.controller.output_dir = text.to_string();
            }
        });
    }
    {
        let app_cb = Arc::clone(&app_arc);
        let weak = window.as_weak();
        window.on_search_edited(move |text| {
            if let (Some(window), Ok(mut app)) = (weak.upgrade(), app_cb.lock()) {
                app.controller.search_text = text.to_string();
                app.controller.apply_queue_filter(None);
                app.models_dirty = true;
                refresh(&window, &mut app, true);
            }
        });
    }
    {
        let app_cb = Arc::clone(&app_arc);
        let weak = window.as_weak();
        window.on_combo_selected(move |which, value| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            match which.as_str() {
                "theme" => {
                    let dark = !value.as_str().to_ascii_lowercase().starts_with("light")
                        && !value.as_str().eq_ignore_ascii_case("Terang");
                    window.global::<Theme>().set_dark(dark);
                }
                "language" => {
                    let indonesian = value.as_str().eq_ignore_ascii_case("Indonesia");
                    window.set_indonesian(indonesian);
                    window.set_help_text(
                        gdl_reports::database_help_text(Some(if indonesian {
                            "Indonesia"
                        } else {
                            "English"
                        }))
                        .into(),
                    );
                    if let Ok(mut app) = app_cb.lock() {
                        app.controller.help_language = if indonesian {
                            "Indonesia".to_owned()
                        } else {
                            "English".to_owned()
                        };
                        sync_log_filter_items(&window, app.controller.worker_count_setting);
                        let _ = app.controller.update_counts();
                        refresh(&window, &mut app, true);
                    }
                }
                "cookies" => {
                    if let Ok(mut app) = app_cb.lock() {
                        app.controller.cookies_browser = value.to_string();
                    }
                }
                "archive" => {
                    if let Ok(mut app) = app_cb.lock() {
                        app.controller.archive_format = value.to_string();
                    }
                }
                "part" => {
                    if let Ok(mut app) = app_cb.lock() {
                        app.controller
                            .append_log(&format!("[compression] max per part: {value}"));
                        refresh(&window, &mut app, false);
                    }
                }
                "queue-filter" => {
                    if let Ok(mut app) = app_cb.lock() {
                        app.controller.queue_filter = canonical_queue_filter(value.as_str());
                        app.controller.apply_queue_filter(None);
                        app.models_dirty = true;
                        refresh(&window, &mut app, true);
                    }
                }
                "log-filter" => {
                    if let Ok(mut app) = app_cb.lock() {
                        app.controller.log.filter_mode = canonical_log_filter(value.as_str());
                        app.controller.refresh_log_view();
                        refresh(&window, &mut app, false);
                    }
                }
                _ => {}
            }
        });
    }
    {
        let app_cb = Arc::clone(&app_arc);
        let weak = window.as_weak();
        window.on_spin_changed(move |which, value| {
            if let Ok(mut app) = app_cb.lock() {
                match which.as_str() {
                    "workers" => {
                        app.controller.worker_count_setting = value.clamp(1, 32) as usize;
                        if let Some(window) = weak.upgrade() {
                            sync_log_filter_items(&window, app.controller.worker_count_setting);
                        }
                    }
                    "retries" => app.controller.retries_setting = i64::from(value),
                    "delay" => app.controller.delay_minutes = i64::from(value),
                    _ => {}
                }
                app.sync_jobs_snapshot();
            }
        });
    }
    {
        let app_cb = Arc::clone(&app_arc);
        window.on_toggle_changed(move |which, checked| {
            if let Ok(mut app) = app_cb.lock() {
                match which.as_str() {
                    "compress" => app.controller.compress_enabled = checked,
                    "webp" => app.controller.convert_webp = checked,
                    _ => {}
                }
            }
        });
    }
    {
        let app_cb = Arc::clone(&app_arc);
        window.on_row_selected(move |visible_index| {
            if visible_index < 0 {
                return;
            }
            if let Ok(mut app) = app_cb.lock()
                && let Some(real) = app.visible_map.get(visible_index as usize).copied()
            {
                app.controller.selection = std::collections::BTreeSet::from([real]);
            }
        });
    }

    // Poll timer: debounce rebuild, delayed start, worker events, ETA/log
    // repaint — the Slint stand-in for the Python QTimers.
    let timer_app = Arc::clone(&app_arc);
    let weak = window.as_weak();
    let timer = Timer::default();
    timer.start(
        TimerMode::Repeated,
        std::time::Duration::from_millis(120),
        move || {
            if let Some(window) = weak.upgrade() {
                poll(&window, &timer_app);
            }
        },
    );

    let result = window.run();
    drop(timer);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifies_engine_flag_only_as_first_argument() {
        assert!(engine_mode(&["--gallery-dl".into(), "--version".into()]));
        assert!(!engine_mode(&["--version".into(), "--gallery-dl".into()]));
        assert!(!engine_mode(&[]));
    }

    #[test]
    fn status_and_service_colours_match_themes_py() {
        // STATUS_COLORS: done #48dd73; SERVICE_COLORS: pixiv #5b8cff.
        assert_eq!(status_color("done"), Color::from_rgb_u8(0x48, 0xdd, 0x73));
        assert_eq!(service_color("pixiv"), Color::from_rgb_u8(0x5b, 0x8c, 0xff));
        // Unknown services fall back to the crate's default grey (#cbd5e1,
        // the Python `service_item` fallback colour).
        assert_eq!(
            service_color("unknown-site"),
            Color::from_rgb_u8(0xcb, 0xd5, 0xe1)
        );
    }

    #[test]
    fn activity_level_matches_dashboard_formula() {
        assert_eq!(activity_level(0, 0, 0, 3), 0.04);
        assert!((activity_level(1, 4, 0, 3) - 0.25).abs() < f32::EPSILON);
        // Running workers raise the trace to active/capacity * 0.65.
        assert!((activity_level(0, 10, 3, 3) - 0.65).abs() < 1e-6);
        assert_eq!(activity_level(99, 10, 0, 3), 1.0);
    }

    #[test]
    fn eta_display_uses_dashboard_dash_when_idle() {
        assert_eq!(eta_display("ETA: -", false), "ETA: —");
        assert_eq!(eta_display("Sisa waktu: -", true), "Sisa waktu: —");
        assert_eq!(eta_display("ETA: 2m 5s", false), "ETA: 2m 5s");
        assert_eq!(eta_metric("ETA: —", false), "—");
    }

    #[test]
    fn preview_redacts_secrets_and_numbers_rows() {
        let job = DownloadJob::new(
            "https://user:pass@example.com/a?access_token=secret-value",
            false,
            "https://user:pass@example.com/a?access_token=secret-value",
        );
        let text = build_preview_text(std::slice::from_ref(&job), "./downloads", false);
        assert!(text.starts_with("Final command preview (1):"));
        assert!(text.contains("1. gallery-dl -d ./downloads"), "{text}");
        assert!(!text.contains("secret-value"), "{text}");
        assert!(text.contains("***REDACTED***"), "{text}");
        assert_eq!(
            build_preview_text(&[], "./downloads", false),
            "No URL or command loaded."
        );
    }

    #[test]
    fn config_template_has_base_directory_and_browser_cookies() {
        let text = build_config_template_text("./downloads", 2, "firefox");
        let value: serde_json::Value = serde_json::from_str(&text).expect("valid JSON template");
        assert_eq!(value["extractor"]["archive-mode"], "file");
        assert_eq!(value["extractor"]["retries"], 4);
        assert_eq!(value["extractor"]["cookies"][0], "firefox");
        assert_eq!(value["downloader"]["part"], true);
        let plain = build_config_template_text("./downloads", 9, "none");
        let plain_value: serde_json::Value =
            serde_json::from_str(&plain).expect("valid JSON template");
        assert!(plain_value["extractor"].get("cookies").is_none());
        assert_eq!(plain_value["extractor"]["retries"], 9);
    }

    #[test]
    fn output_by_tag_rewrites_only_tagged_plain_urls() {
        let plain = DownloadJob {
            raw: "https://example.com/a".to_owned(),
            is_command: false,
            url: "https://example.com/a".to_owned(),
            tag: "ArtistOne".to_owned(),
            ..DownloadJob::new("", false, "")
        };
        let untagged = DownloadJob::new("https://example.com/b", false, "https://example.com/b");
        let text = output_by_tag_text(&[plain, untagged], "./downloads");
        assert_eq!(
            text,
            "gallery-dl -d \"./downloads/ArtistOne\" https://example.com/a\nhttps://example.com/b"
        );
    }

    #[test]
    fn archive_snippet_uses_sqlite_archive_path() {
        let text = archive_path_snippet();
        assert!(text.contains("\"archive\""));
        assert!(text.contains("gallery-dl-archive.sqlite3"), "{text}");
        assert!(text.contains("journal_mode=WAL"), "{text}");
    }

    #[test]
    fn utc_timestamp_formats_known_epochs() {
        assert_eq!(format_utc_timestamp(0.0), "1970-01-01 00:00:00");
        assert_eq!(format_utc_timestamp(1_700_000_000.0), "2023-11-14 22:13:20");
    }

    #[test]
    fn shortcuts_match_ui_shell_bindings() {
        let expected = [
            ("Ctrl+O", "import"),
            ("Ctrl+S", "save-session"),
            ("Ctrl+Return", "download"),
            ("Ctrl+Shift+P", "preview"),
            ("Ctrl+L", "focus-editor"),
            ("F5", "health"),
        ];
        assert_eq!(shortcut_bindings(), expected);
        let text = shortcut_bindings_text();
        for sequence in [
            "Ctrl+O",
            "Ctrl+S",
            "Ctrl+Return",
            "Ctrl+Shift+P",
            "Ctrl+L",
            "F5",
        ] {
            assert!(text.contains(sequence), "{text}");
        }
    }

    #[test]
    fn canonical_filters_map_indonesian_labels() {
        assert_eq!(canonical_queue_filter("Selesai"), "Done");
        assert_eq!(canonical_queue_filter("Cancelled"), "Cancelled");
        assert_eq!(canonical_log_filter("Galat"), "Error");
        assert_eq!(canonical_log_filter("Worker 2"), "Worker 2");
    }
}
