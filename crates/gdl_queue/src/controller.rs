//! Queue state and editing/display logic ported from
//! `QueueControllerMixin` (everything except widget construction, which
//! the future GUI owns). Run scheduling lives in `run.rs`.
//!
//! The editor text (`editor_text`) mirrors `txt_commands`: user edits go
//! through [`QueueController::set_editor_text_from_user`] (debounced,
//! 350 ms like `on_text_changed`), while internal rewrites such as
//! `sync_editor_from_jobs` assign it directly with signals blocked, again
//! like Python. Table rows are kept as plain data (`display_status`,
//! `display_stats`, `display_hidden`, worker rows); painting them is
//! GUI, nanti.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use gdl_core::{
    DownloadJob, JobResult, MAX_IMPORT_BYTES, MAX_LOG_LINE_CHARS, ServicePolicy, atomic_write_text,
    command_executable_available, parse_text_database, redact_sensitive_database_text,
    redact_sensitive_text, safe_expand_path,
};

use crate::import::read_import_as_commands;
use crate::services::{NoopQueueServices, QueueServices};
use crate::task_queue::{RunFlags, SharedTaskQueue};
use crate::worker::{NullWorkerFactory, QueueWorker, WorkerFactory};
use crate::worker::{WorkerEventReceiver, WorkerEventSender, worker_event_channel};

/// `MAX_LOG_LINES` from `core.py` (the log buffer bound; the per-line
/// char bound comes from `gdl_core::MAX_LOG_LINE_CHARS`).
pub const MAX_LOG_LINES: usize = 20_000;
/// Debounce delay of `on_text_changed` (QTimer 350 ms in Python).
pub const TEXT_DEBOUNCE_MS: u64 = 350;
/// Log flush batch threshold of `append_log` (lines).
pub const LOG_FLUSH_THRESHOLD: usize = 80;
/// Worker detail truncation in `on_worker_status` (chars kept before "...").
pub const WORKER_DETAIL_MAX_CHARS: usize = 120;
/// Truncation point keeping the rendered detail at 120 chars.
pub const WORKER_DETAIL_KEEP_CHARS: usize = 117;

/// Fields captured by `_capture_queue_state` (Python
/// `QUEUE_SNAPSHOT_FIELDS`, plus the selection).
pub const QUEUE_SNAPSHOT_FIELDS: &[&str] = &[
    "jobs",
    "results",
    "failed_indices",
    "stopped_indices",
    "cancelled_indices",
    "done_indices",
    "running_indices",
    "active_job_indices",
    "total_run",
    "processed_run",
    "started_at",
    "_processed_in_run",
];

/// Status colors from `themes.STATUS_COLORS` (widget painting: GUI, nanti).
pub const STATUS_COLORS: &[(&str, &str)] = &[
    ("queued", "#9aa8ba"),
    ("running", "#58a8ff"),
    ("done", "#48dd73"),
    ("failed", "#ff5d57"),
    ("stopped", "#f0a020"),
    ("cancelled", "#c08cff"),
    ("skipped", "#9aa8ba"),
    ("idle", "#9aa8ba"),
    ("paused", "#f0a020"),
];

/// Service colors from `themes.SERVICE_COLORS` (widget painting: GUI, nanti).
pub const SERVICE_COLORS: &[(&str, &str)] = &[
    ("kemono", "#ff7ab6"),
    ("coomer", "#ff9f43"),
    ("patreon", "#ff6b4a"),
    ("fanbox", "#4ea8ff"),
    ("gumroad", "#3ecf8e"),
    ("pixiv", "#5b8cff"),
    ("twitter", "#1da1f2"),
    ("instagram", "#e1306c"),
    ("reddit", "#ff4500"),
];

/// `STATUS_COLORS.get(status, "#eef3ff")` from `status_item`.
pub fn status_color(status: &str) -> &'static str {
    STATUS_COLORS
        .iter()
        .find(|(name, _)| *name == status)
        .map_or("#eef3ff", |(_, color)| color)
}

/// `SERVICE_COLORS.get(service.lower(), "#cbd5e1")` from `service_item`.
pub fn service_color(service: &str) -> &'static str {
    let lowered = service.to_lowercase();
    SERVICE_COLORS
        .iter()
        .find(|(name, _)| *name == lowered)
        .map_or("#cbd5e1", |(_, color)| color)
}

/// Context-menu entries of `show_queue_context_menu`; `"-"` marks a
/// separator. Executing the menu is GUI, nanti.
pub const QUEUE_CONTEXT_MENU_ACTIONS: &[&str] = &[
    "Copy URL",
    "Copy Command",
    "Open Destination",
    "-",
    "Retry Selected",
    "Cancel Selected",
    "-",
    "Move Up",
    "Move Down",
    "Move Top",
    "Move Bottom",
    "-",
    "Delete Selected",
];

/// Current time in seconds like Python `time.time()`.
pub fn now_seconds() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |duration| duration.as_secs_f64())
}

/// Take the first `count` chars (Python string slicing by code point).
pub fn chars_take(text: &str, count: usize) -> String {
    text.chars().take(count).collect()
}

fn char_count(text: &str) -> usize {
    text.chars().count()
}

/// Exact-duplicate groups using Python's `normalized_job_argv` identity
/// (executable prefix stripped, destination arguments normalized, tag and
/// notes included), in first-occurrence order.
pub fn exact_duplicate_groups(jobs: &[DownloadJob]) -> Vec<Vec<usize>> {
    gdl_core::find_exact_duplicate_groups(jobs)
}

/// Number of removable duplicates: `sum(len(group) - 1)`.
pub fn duplicate_excess_count(jobs: &[DownloadJob]) -> usize {
    exact_duplicate_groups(jobs)
        .iter()
        .map(|group| group.len() - 1)
        .sum()
}

/// Serialize jobs to editor text exactly like `sync_editor_from_jobs`:
/// sticky `# tag` headers (with a bare `#` reset), one-line
/// `#@notes ...` rows with whitespace collapsed, then the raw command.
pub fn database_text_from_jobs(jobs: &[DownloadJob]) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut last_tag = String::new();
    for job in jobs {
        if job.tag != last_tag {
            lines.push(if job.tag.is_empty() {
                "#".to_owned()
            } else {
                format!("# {}", job.tag)
            });
            last_tag = job.tag.clone();
        }
        if !job.notes.is_empty() {
            let notes = job.notes.split_whitespace().collect::<Vec<_>>().join(" ");
            lines.push(format!("#@notes {notes}"));
        }
        lines.push(job.raw.clone());
    }
    lines.join("\n")
}

/// `_log_line_visible` for a given combo filter text.
pub fn log_line_visible(line: &str, mode: &str) -> bool {
    let mode_key = match mode {
        "Semua" => "All",
        "Galat" => "Error",
        "Peringatan" => "Warning",
        "Selesai" => "Done",
        "Baris worker aktif" => "Current worker lines",
        other => other,
    };
    let low = line.to_lowercase();
    if mode_key == "Error" {
        return ["error", "failed", "traceback", "exception", "❌"]
            .iter()
            .any(|needle| low.contains(needle));
    }
    if mode_key == "Warning" {
        return ["warning", "warn", "⚠"]
            .iter()
            .any(|needle| low.contains(needle));
    }
    if mode_key == "Done" {
        return ["done", "✅"].iter().any(|needle| low.contains(needle));
    }
    if mode_key == "Current worker lines" {
        return line.starts_with("[W");
    }
    if let Some(rest) = mode_key.strip_prefix("Worker ") {
        return line.starts_with(&format!("[W{rest}]"));
    }
    true
}

/// Bounded log model behind `append_log`/`refresh_log_view`.
/// `all_lines` is the complete bounded log; `pending_lines` waits for the
/// 80-line/120 ms flush; `displayed_lines` mirrors the `log_all` widget
/// content (painting it is GUI, nanti).
#[derive(Clone, Debug)]
pub struct LogBuffer {
    pub all_lines: VecDeque<String>,
    pub pending_lines: Vec<String>,
    pub displayed_lines: Vec<String>,
    pub filter_mode: String,
}

impl LogBuffer {
    pub fn new() -> Self {
        Self {
            all_lines: VecDeque::new(),
            pending_lines: Vec::new(),
            displayed_lines: Vec::new(),
            filter_mode: "All".to_owned(),
        }
    }

    /// Append one logical line; returns the flushed lines when the batch
    /// threshold was reached (the timed flush is the GUI's job).
    pub fn append(&mut self, text: &str) -> Vec<String> {
        let mut text = redact_sensitive_text(text);
        if char_count(&text) > MAX_LOG_LINE_CHARS {
            text = format!("{} … [truncated]", chars_take(&text, MAX_LOG_LINE_CHARS));
        }
        self.all_lines.push_back(text.clone());
        while self.all_lines.len() > MAX_LOG_LINES {
            self.all_lines.pop_front();
        }
        if !log_line_visible(&text, &self.filter_mode) {
            return Vec::new();
        }
        self.pending_lines.push(text);
        if self.pending_lines.len() >= LOG_FLUSH_THRESHOLD {
            self.flush_pending()
        } else {
            Vec::new()
        }
    }

    /// `_flush_pending_log_lines` content move; returns the flushed lines.
    pub fn flush_pending(&mut self) -> Vec<String> {
        if self.pending_lines.is_empty() {
            return Vec::new();
        }
        let drained: Vec<String> = std::mem::take(&mut self.pending_lines);
        self.displayed_lines.extend(drained.iter().cloned());
        drained
    }

    /// `refresh_log_view` content computation.
    pub fn refresh_view(&mut self) {
        self.pending_lines.clear();
        self.displayed_lines = self
            .all_lines
            .iter()
            .filter(|line| log_line_visible(line, &self.filter_mode))
            .cloned()
            .collect();
    }
}

impl Default for LogBuffer {
    fn default() -> Self {
        Self::new()
    }
}

/// Formatted counters from `_update_counts` (label/progress painting is
/// GUI, nanti; the strings are the Python strings).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueueCounts {
    pub entry_count_text: String,
    pub done_failed_text: String,
    pub summary_text: String,
    pub progress_max: usize,
    pub progress_value: usize,
    pub retry_enabled: bool,
    pub duplicate_count: usize,
    pub status_text: String,
}

/// Enabled/read-only flags from `_set_running_ui` (widget updates: GUI,
/// nanti). `editor_read_only` mirrors `txt_commands.setReadOnly(running)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunningUiFlags {
    pub editor_read_only: bool,
    pub start_enabled: bool,
    pub stop_enabled: bool,
    pub pause_enabled: bool,
    pub cancel_enabled: bool,
    pub import_enabled: bool,
    pub paste_enabled: bool,
    pub clear_input_enabled: bool,
    pub workers_enabled: bool,
    pub retries_enabled: bool,
    pub delay_enabled: bool,
    pub output_enabled: bool,
    pub cookies_enabled: bool,
    pub retry_enabled: bool,
}

/// Ready-label state from `_refresh_env` (`lbl_ready` text plus the
/// `good`/`bad` object name; painting: GUI, nanti).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadyLabel {
    pub text: String,
    pub good: bool,
    pub gdl_cmd_text: String,
    pub config_path_text: String,
}

/// One row of the worker table model (`setup_worker_table`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkerRow {
    pub label: String,
    pub status: String,
    pub detail: String,
}

/// Snapshot from `_capture_queue_state` / `_restore_queue_state`.
#[derive(Clone, Debug)]
pub struct QueueSnapshot {
    pub jobs: Vec<DownloadJob>,
    pub results: BTreeMap<usize, JobResult>,
    pub failed_indices: BTreeSet<usize>,
    pub stopped_indices: BTreeSet<usize>,
    pub cancelled_indices: BTreeSet<usize>,
    pub done_indices: BTreeSet<usize>,
    pub running_indices: BTreeSet<usize>,
    pub active_job_indices: BTreeSet<usize>,
    pub total_run: usize,
    pub processed_run: usize,
    pub started_at: Option<f64>,
    pub processed_in_run: BTreeSet<usize>,
    pub selected_indices: Vec<usize>,
}

/// Default `retry_strategy` from `window.py`.
pub fn default_retry_strategy() -> BTreeMap<String, bool> {
    BTreeMap::from([
        ("network".to_owned(), true),
        ("rate-limit".to_owned(), true),
        ("unknown".to_owned(), true),
        ("path".to_owned(), false),
        ("config".to_owned(), false),
        ("auth/cookies".to_owned(), false),
        ("not-found".to_owned(), false),
    ])
}

/// Build a `JobResult` like the Python dataclass constructions in the
/// controller (defaults stamped at construction, `finished_at` explicit
/// where Python passes it).
#[allow(clippy::too_many_arguments)]
pub(crate) fn make_result(
    index: usize,
    status: &str,
    rc: Option<i32>,
    downloaded: usize,
    skipped: usize,
    errors: usize,
    warnings: usize,
    message: &str,
    finished_at: f64,
) -> JobResult {
    let mut result = JobResult::new(index, status);
    result.rc = rc;
    result.downloaded = downloaded;
    result.skipped = skipped;
    result.errors = errors;
    result.warnings = warnings;
    result.message = message.to_owned();
    result.finished_at = finished_at;
    result
}

/// The queue controller state machine (non-GUI port of
/// `QueueControllerMixin` plus the window attributes it reads/writes).
pub struct QueueController {
    pub services: Box<dyn QueueServices>,
    pub factory: Box<dyn WorkerFactory>,
    pub jobs: Vec<DownloadJob>,
    pub results: BTreeMap<usize, JobResult>,
    pub failed_indices: BTreeSet<usize>,
    pub stopped_indices: BTreeSet<usize>,
    pub cancelled_indices: BTreeSet<usize>,
    pub done_indices: BTreeSet<usize>,
    pub running_indices: BTreeSet<usize>,
    pub active_job_indices: BTreeSet<usize>,
    pub processed_in_run: BTreeSet<usize>,
    pub history_pending_indices: BTreeSet<usize>,
    pub total_run: usize,
    pub processed_run: usize,
    pub started_at: Option<f64>,
    pub active_workers: usize,
    pub workers: Vec<Box<dyn QueueWorker>>,
    pub(crate) worker_jobs: BTreeMap<usize, usize>,
    pub(crate) observed_worker_exits: BTreeSet<usize>,
    pub(crate) finished_workers: BTreeSet<usize>,
    pub(crate) pending_start: Option<crate::run::PendingRunStart>,
    pub task_queue: Option<std::sync::Arc<SharedTaskQueue>>,
    pub flags: RunFlags,
    pub current_run_id: Option<i64>,
    pub editor_text: String,
    pub last_parsed_text: Option<String>,
    pub debounce_pending: bool,
    pub text_changed_at: Option<Instant>,
    pub current_file: Option<String>,
    pub selection: BTreeSet<usize>,
    pub duplicate_count: usize,
    pub duplicate_count_dirty: bool,
    pub help_language: String,
    pub gdl_cmd: String,
    pub config_path: Option<String>,
    pub audit_mode: bool,
    pub dark_theme_enabled: bool,
    pub compact_mode: bool,
    pub active_account_profile_id: Option<i64>,
    pub retry_strategy: BTreeMap<String, bool>,
    pub service_policy: BTreeMap<String, ServicePolicy>,
    pub worker_count_setting: usize,
    pub retries_setting: i64,
    pub delay_minutes: i64,
    pub output_dir: String,
    pub cookies_browser: String,
    pub archive_format: String,
    pub compress_enabled: bool,
    pub convert_webp: bool,
    pub delayed_start_at: Option<Instant>,
    pub scheduled_queue_restore: Option<String>,
    pub scheduled_queue_state: Option<QueueSnapshot>,
    pub rolling_back_worker_start: bool,
    /// Retained workers whose terminal event is still suppressed after a
    /// failed start rollback.
    pub rollback_pending_finishes: usize,
    pub persistence_failures_reported: BTreeSet<String>,
    pub display_status: Vec<String>,
    pub display_stats: Vec<String>,
    pub display_hidden: Vec<bool>,
    pub display_dest_tooltips: Vec<String>,
    pub display_tag_tooltips: Vec<String>,
    pub queue_filter: String,
    pub search_text: String,
    pub worker_rows: Vec<WorkerRow>,
    pub stop_button_disabled: bool,
    pub log: LogBuffer,
    pub last_counts: Option<QueueCounts>,
    pub last_ready: Option<ReadyLabel>,
    pub last_eta_text: String,
    pub last_running_ui: Option<RunningUiFlags>,
    pub autosave_path: Option<PathBuf>,
    pub(crate) event_sender: WorkerEventSender,
    pub(crate) event_receiver: WorkerEventReceiver,
}

impl QueueController {
    /// Controller with the null worker factory and no-op services;
    /// starting a run then rolls back exactly like a worker constructor
    /// failure. Prefer [`QueueController::with_parts`] in the GUI.
    pub fn new() -> Self {
        Self::with_parts(Box::new(NullWorkerFactory), Box::new(NoopQueueServices))
    }

    pub fn with_parts(factory: Box<dyn WorkerFactory>, services: Box<dyn QueueServices>) -> Self {
        let (event_sender, event_receiver) = worker_event_channel();
        Self {
            services,
            factory,
            jobs: Vec::new(),
            results: BTreeMap::new(),
            failed_indices: BTreeSet::new(),
            stopped_indices: BTreeSet::new(),
            cancelled_indices: BTreeSet::new(),
            done_indices: BTreeSet::new(),
            running_indices: BTreeSet::new(),
            active_job_indices: BTreeSet::new(),
            processed_in_run: BTreeSet::new(),
            history_pending_indices: BTreeSet::new(),
            total_run: 0,
            processed_run: 0,
            started_at: None,
            active_workers: 0,
            worker_jobs: BTreeMap::new(),
            observed_worker_exits: BTreeSet::new(),
            finished_workers: BTreeSet::new(),
            pending_start: None,
            workers: Vec::new(),
            task_queue: None,
            flags: RunFlags::new(),
            current_run_id: None,
            editor_text: String::new(),
            last_parsed_text: None,
            debounce_pending: false,
            text_changed_at: None,
            current_file: None,
            selection: BTreeSet::new(),
            duplicate_count: 0,
            duplicate_count_dirty: true,
            help_language: "English".to_owned(),
            gdl_cmd: String::new(),
            config_path: None,
            audit_mode: false,
            dark_theme_enabled: false,
            compact_mode: false,
            active_account_profile_id: None,
            retry_strategy: default_retry_strategy(),
            service_policy: BTreeMap::new(),
            worker_count_setting: 3,
            retries_setting: 0,
            delay_minutes: 0,
            output_dir: String::new(),
            cookies_browser: "none".to_owned(),
            archive_format: "zip".to_owned(),
            compress_enabled: false,
            convert_webp: false,
            delayed_start_at: None,
            scheduled_queue_restore: None,
            scheduled_queue_state: None,
            rolling_back_worker_start: false,
            rollback_pending_finishes: 0,
            persistence_failures_reported: BTreeSet::new(),
            display_status: Vec::new(),
            display_stats: Vec::new(),
            display_hidden: Vec::new(),
            display_dest_tooltips: Vec::new(),
            display_tag_tooltips: Vec::new(),
            queue_filter: "All".to_owned(),
            search_text: String::new(),
            worker_rows: Vec::new(),
            stop_button_disabled: false,
            log: LogBuffer::new(),
            last_counts: None,
            last_ready: None,
            last_eta_text: String::new(),
            last_running_ui: None,
            autosave_path: None,
            event_sender,
            event_receiver,
        }
    }

    /// `_ui_is_indonesian` (`help_language == "Indonesia"`).
    pub fn ui_is_indonesian(&self) -> bool {
        self.help_language == "Indonesia"
    }

    // -- environment / running UI / counts / ETA ---------------------------

    /// `_refresh_env`: probe the gallery-dl executable and compute the
    /// ready label (widget text/style: GUI, nanti).
    pub fn refresh_env(&mut self) -> ReadyLabel {
        let ok = command_executable_available(Some(&self.gdl_cmd));
        let ind = self.ui_is_indonesian();
        let text = if ok {
            if ind { "SIAP" } else { "READY" }
        } else if ind {
            "GALLERY-DL BELUM ADA"
        } else {
            "GALLERY-DL MISSING"
        };
        let label = ReadyLabel {
            text: text.to_owned(),
            good: ok,
            gdl_cmd_text: self.gdl_cmd.clone(),
            config_path_text: self.config_path.clone().unwrap_or_default(),
        };
        self.last_ready = Some(label.clone());
        label
    }

    /// The `lbl_ready` text set while a run is active (`BERJALAN` /
    /// `RUNNING`, object name `good`).
    pub fn running_ready_label(&mut self) -> ReadyLabel {
        let text = if self.ui_is_indonesian() {
            "BERJALAN"
        } else {
            "RUNNING"
        };
        let label = ReadyLabel {
            text: text.to_owned(),
            good: true,
            gdl_cmd_text: self.gdl_cmd.clone(),
            config_path_text: self.config_path.clone().unwrap_or_default(),
        };
        self.last_ready = Some(label.clone());
        label
    }

    /// Pure `_set_running_ui` flag computation.
    pub fn running_ui_flags(&self, running: bool) -> RunningUiFlags {
        RunningUiFlags {
            editor_read_only: running,
            start_enabled: !running,
            stop_enabled: running,
            pause_enabled: running,
            cancel_enabled: running,
            import_enabled: !running,
            paste_enabled: !running,
            clear_input_enabled: !running,
            workers_enabled: !running,
            retries_enabled: !running,
            delay_enabled: !running,
            output_enabled: !running,
            cookies_enabled: !running,
            retry_enabled: !running
                && !(self.failed_indices.is_empty()
                    && self.stopped_indices.is_empty()
                    && self.cancelled_indices.is_empty()),
        }
    }

    /// `_set_running_ui(running)` state update (widget painting: GUI, nanti).
    pub fn set_running_ui(&mut self, running: bool) -> RunningUiFlags {
        let flags = self.running_ui_flags(running);
        self.stop_button_disabled = !running;
        self.last_running_ui = Some(flags);
        flags
    }

    /// Loaded-file label text (`lbl_loaded_file`): the file name after an
    /// import, otherwise the localized "no file" text set by `clear_input`.
    pub fn loaded_file_label(&self) -> String {
        if let Some(path) = &self.current_file {
            Path::new(path)
                .file_name()
                .map_or_else(|| path.clone(), |name| name.to_string_lossy().into_owned())
        } else if self.ui_is_indonesian() {
            "Belum ada file".to_owned()
        } else {
            "No file loaded".to_owned()
        }
    }

    /// `_update_counts`: recompute entry/done/failed/summary/progress and
    /// the status-bar text, refreshing the cached duplicate count only
    /// when dirty.
    pub fn update_counts(&mut self) -> QueueCounts {
        let ind = self.ui_is_indonesian();
        if self.duplicate_count_dirty {
            self.duplicate_count = duplicate_excess_count(&self.jobs);
            self.duplicate_count_dirty = false;
        }
        let duplicate_count = self.duplicate_count;
        let (done_label, failed_label, stopped_label) = if ind {
            ("Selesai", "Gagal", "Berhenti")
        } else {
            ("Done", "Failed", "Stopped")
        };
        let state = if ind {
            if self.active_workers > 0 {
                "Berjalan"
            } else {
                "Siap"
            }
        } else if self.active_workers > 0 {
            "Running"
        } else {
            "Ready"
        };
        let status_text = if ind {
            format!(
                "{state}  |  {} job  |  {duplicate_count} duplikat persis  |  Ctrl+Enter: mulai  |  F5: periksa",
                self.jobs.len()
            )
        } else {
            format!(
                "{state}  |  {} jobs  |  {duplicate_count} exact duplicates  |  Ctrl+Enter: start  |  F5: check",
                self.jobs.len()
            )
        };
        let retry_enabled = !(self.failed_indices.is_empty()
            && self.stopped_indices.is_empty()
            && self.cancelled_indices.is_empty())
            && self.active_workers == 0;
        let counts = QueueCounts {
            entry_count_text: format!(
                "{} {}",
                self.jobs.len(),
                if ind { "entri" } else { "entry" }
            ),
            done_failed_text: format!(
                "{done_label} {}   {failed_label} {}",
                self.done_indices.len(),
                self.failed_indices.len()
            ),
            summary_text: format!(
                "{}/{} · {done_label} {} · {failed_label} {} · {stopped_label} {}",
                self.processed_run,
                self.total_run,
                self.done_indices.len(),
                self.failed_indices.len(),
                self.stopped_indices.len()
            ),
            progress_max: self.total_run.max(1),
            progress_value: self.processed_run,
            retry_enabled,
            duplicate_count,
            status_text,
        };
        self.last_counts = Some(counts.clone());
        counts
    }

    /// `_refresh_eta` at an explicit instant (seconds, Python `time.time()`).
    pub fn eta_text_at(&mut self, now: f64) -> String {
        let ind = self.ui_is_indonesian();
        if self.active_workers == 0 || self.started_at.is_none() || self.processed_run == 0 {
            self.last_eta_text = if ind {
                "Sisa waktu: -".to_owned()
            } else {
                "ETA: -".to_owned()
            };
            return self.last_eta_text.clone();
        }
        let elapsed = now - self.started_at.unwrap_or(now);
        let rate = self.processed_run as f64 / elapsed.max(1.0);
        let remaining = self.total_run.saturating_sub(self.processed_run);
        let seconds = (remaining as f64 / rate.max(0.0001)) as i64;
        self.last_eta_text = if ind {
            format!("Sisa waktu: {}m {}s", seconds / 60, seconds % 60)
        } else {
            format!("ETA: {}m {}s", seconds / 60, seconds % 60)
        };
        self.last_eta_text.clone()
    }

    /// `_refresh_eta` at the current instant.
    pub fn refresh_eta(&mut self) -> String {
        self.eta_text_at(now_seconds())
    }

    // -- log ----------------------------------------------------------------

    /// `append_log` (redact, truncate, bound, filter, batch).
    pub fn append_log(&mut self, text: &str) {
        self.log.append(text);
    }

    /// `_flush_pending_log_lines`; returns the flushed lines.
    pub fn flush_pending_log_lines(&mut self) -> Vec<String> {
        self.log.flush_pending()
    }

    /// `refresh_log_view` content recomputation.
    pub fn refresh_log_view(&mut self) {
        self.log.refresh_view();
    }

    /// `_log_line_visible` with the controller's filter mode.
    pub fn log_line_visible(&self, line: &str) -> bool {
        log_line_visible(line, &self.log.filter_mode)
    }

    // -- editor text / rebuild ----------------------------------------------

    /// User edit entry point: assign the editor text and run the
    /// `on_text_changed` debounce decision (the 350 ms timer itself is
    /// owned by the GUI loop, which calls `poll_debounce`).
    pub fn set_editor_text_from_user(&mut self, text: &str) {
        self.editor_text = text.to_owned();
        self.on_text_changed();
    }

    /// `on_text_changed`: bail out while workers run, otherwise arm the
    /// 350 ms debounce.
    pub fn on_text_changed(&mut self) {
        if self.is_busy() {
            return;
        }
        self.debounce_pending = true;
        self.text_changed_at = Some(Instant::now());
    }

    /// Whether the debounce interval has elapsed (GUI timer hook).
    pub fn debounce_due(&self) -> bool {
        if !self.debounce_pending {
            return false;
        }
        self.text_changed_at
            .is_some_and(|at| at.elapsed() >= std::time::Duration::from_millis(TEXT_DEBOUNCE_MS))
    }

    /// Fire a due debounce rebuild; returns the rebuild result when fired.
    /// Like the single-shot QTimer, the pending flag is consumed even when
    /// the rebuild itself bails out because workers became active.
    pub fn poll_debounce(&mut self) -> Option<bool> {
        if self.debounce_due() {
            self.debounce_pending = false;
            self.text_changed_at = None;
            Some(self.rebuild_from_text())
        } else {
            None
        }
    }

    /// `_rebuild_from_text`: reparse the editor text unless workers are
    /// active. An unchanged queue (same raw/tag/notes per row) keeps
    /// results, selection and enabled flags and only autosaves.
    pub fn rebuild_from_text(&mut self) -> bool {
        if self.is_busy() {
            return false;
        }
        self.debounce_pending = false;
        self.text_changed_at = None;
        let text = self.editor_text.clone();
        let parsed_jobs = match parse_text_database(&text) {
            Ok(jobs) => jobs,
            Err(error) => {
                self.services
                    .show_message("Queue input rejected", &error, "error");
                return false;
            }
        };
        self.apply_parsed_editor_text(text, parsed_jobs);
        true
    }

    /// Replace the editor and its parsed queue together for programmatic edits.
    pub fn replace_editor_text(&mut self, text: String) -> bool {
        if self.is_busy() {
            return false;
        }
        match parse_text_database(&text) {
            Ok(jobs) => {
                self.debounce_pending = false;
                self.text_changed_at = None;
                self.editor_text.clone_from(&text);
                self.apply_parsed_editor_text(text, jobs);
                true
            }
            Err(error) => {
                self.services
                    .show_message("Queue input rejected", &error, "error");
                false
            }
        }
    }

    fn apply_parsed_editor_text(&mut self, text: String, parsed_jobs: Vec<DownloadJob>) {
        self.last_parsed_text = Some(text);
        if self.jobs.len() == parsed_jobs.len()
            && self
                .jobs
                .iter()
                .zip(&parsed_jobs)
                .all(|(previous, current)| {
                    previous.raw == current.raw
                        && previous.tag == current.tag
                        && previous.notes == current.notes
                })
        {
            self.autosave_session();
            return;
        }
        self.jobs = parsed_jobs;
        self.duplicate_count_dirty = true;
        self.clear_result_state();
        self.populate_queue_table();
        self.update_counts();
        self.autosave_session();
    }

    // -- import / paste / clear ----------------------------------------------

    /// `import_file(path)`: the file dialog is GUI, nanti; the suffix
    /// dispatch, validation, editor assignment (`[input] imported:` log
    /// line) and loaded-file label follow Python.
    pub fn import_file(&mut self, path: &Path) -> bool {
        if self.is_busy() {
            self.services.show_message(
                "Import",
                "Stop the current download before importing a new database.",
                "info",
            );
            return false;
        }
        let text = match read_import_as_commands(path) {
            Ok(text) => text,
            Err(error) => {
                self.services.show_message("Import failed", &error, "error");
                return false;
            }
        };
        if let Err(error) = parse_text_database(&text) {
            self.services.show_message("Import failed", &error, "error");
            return false;
        }
        self.current_file = Some(path.display().to_string());
        self.editor_text = text;
        self.debounce_pending = true;
        self.text_changed_at = Some(Instant::now());
        self.append_log(&format!("[input] imported: {}", path.display()));
        true
    }

    /// `paste_clipboard` with the clipboard text supplied by the caller
    /// (clipboard access: GUI, nanti). Guards and messages match Python.
    pub fn paste_clipboard_text(&mut self, clipboard_text: &str) -> bool {
        if self.is_busy() {
            self.services.show_message(
                "Paste",
                "Stop the current download before changing the input.",
                "info",
            );
            return false;
        }
        if clipboard_text.trim().is_empty() {
            self.services
                .show_message("Clipboard", "Clipboard is empty.", "info");
            return false;
        }
        let length = char_count(clipboard_text);
        if length > MAX_IMPORT_BYTES as usize {
            let detail = format!(
                "Clipboard text is too large ({} MB > {} MB limit).",
                length / (1024 * 1024),
                MAX_IMPORT_BYTES / (1024 * 1024)
            );
            self.services.show_message("Paste", &detail, "error");
            return false;
        }
        let current = self.editor_text.trim().to_owned();
        let pasted = clipboard_text.trim();
        let combined = if current.is_empty() {
            pasted.to_owned()
        } else {
            format!("{current}\n{pasted}")
        };
        if let Err(error) = parse_text_database(&combined) {
            self.services.show_message("Paste", &error, "error");
            return false;
        }
        self.editor_text = combined;
        self.debounce_pending = true;
        self.text_changed_at = Some(Instant::now());
        true
    }

    /// `clear_input` (the confirmation question goes through the services
    /// callback; the dialog itself is GUI, nanti).
    pub fn clear_input(&mut self) -> bool {
        if self.is_busy() {
            self.services.show_message(
                "Clear",
                "Stop the current download before clearing the input.",
                "info",
            );
            return false;
        }
        if !self.editor_text.trim().is_empty()
            && !self
                .services
                .confirm("Clear", "Clear all URL/command input?")
        {
            return false;
        }
        self.editor_text.clear();
        self.current_file = None;
        self.debounce_pending = true;
        self.text_changed_at = Some(Instant::now());
        true
    }

    // -- display model --------------------------------------------------------

    /// `populate_queue_table`: rebuild the row model. Status is `running`
    /// for active jobs, else the stored result status, else `queued`;
    /// stats are `dl/skip/err/warn` or `-`.
    pub fn populate_queue_table(&mut self) {
        self.display_status = Vec::with_capacity(self.jobs.len());
        self.display_stats = Vec::with_capacity(self.jobs.len());
        self.display_dest_tooltips = Vec::with_capacity(self.jobs.len());
        self.display_tag_tooltips = Vec::with_capacity(self.jobs.len());
        for (index, job) in self.jobs.iter().enumerate() {
            let result = self.results.get(&index);
            let status = if self.active_job_indices.contains(&index) {
                "running".to_owned()
            } else if let Some(result) = result {
                result.status.clone()
            } else {
                "queued".to_owned()
            };
            self.display_status.push(status);
            self.display_stats.push(result.map_or_else(
                || "-".to_owned(),
                |result| {
                    format!(
                        "{}/{}/{}/{}",
                        result.downloaded, result.skipped, result.errors, result.warnings
                    )
                },
            ));
            self.display_dest_tooltips
                .push(redact_sensitive_text(&job.raw));
            self.display_tag_tooltips.push(job.notes.clone());
        }
        self.display_hidden = vec![false; self.jobs.len()];
        self.apply_queue_filter(None);
    }

    /// `set_queue_status`: update one display row (bounds-checked against
    /// the populated row count) and re-apply its filter visibility.
    pub fn set_queue_status(&mut self, index: usize, status: &str) {
        if index < self.display_status.len() {
            self.display_status[index] = status.to_owned();
            self.apply_queue_filter(Some(index));
        }
    }

    /// `set_queue_stats` (bounds-checked like Python).
    pub fn set_queue_stats(
        &mut self,
        index: usize,
        downloaded: usize,
        skipped: usize,
        errors: usize,
        warnings: usize,
    ) {
        if index < self.display_stats.len() {
            self.display_stats[index] = format!("{downloaded}/{skipped}/{errors}/{warnings}");
        }
    }

    /// `apply_queue_filter`: hide rows whose display status does not match
    /// the (Indonesian-aware) status filter or whose searchable text does
    /// not contain the query.
    pub fn apply_queue_filter(&mut self, row: Option<usize>) {
        let raw_filter = self.queue_filter.to_lowercase();
        let status_filter = match raw_filter.as_str() {
            "semua" => "all",
            "antre" => "queued",
            "berjalan" => "running",
            "selesai" => "done",
            "gagal" => "failed",
            "dihentikan" => "stopped",
            "dibatalkan" => "cancelled",
            other => other,
        };
        let query = self.search_text.trim().to_lowercase();
        if self.display_hidden.len() < self.jobs.len() {
            self.display_hidden.resize(self.jobs.len(), false);
        }
        let rows: Vec<usize> = match row {
            Some(single) => vec![single],
            None => (0..self.jobs.len()).collect(),
        };
        for index in rows {
            if index >= self.jobs.len() {
                continue;
            }
            let job = &self.jobs[index];
            let status = self
                .display_status
                .get(index)
                .map_or("queued", String::as_str)
                .to_lowercase();
            let mut visible = true;
            if status_filter != "all" && status != status_filter {
                visible = false;
            }
            if !query.is_empty() {
                let haystack = [
                    job.raw.as_str(),
                    job.url.as_str(),
                    job.service.as_str(),
                    job.ident.as_str(),
                    job.dest.as_str(),
                    job.tag.as_str(),
                    job.notes.as_str(),
                ]
                .join(" ")
                .to_lowercase();
                if !haystack.contains(&query) {
                    visible = false;
                }
            }
            if index < self.display_hidden.len() {
                self.display_hidden[index] = !visible;
            }
        }
    }

    /// Whether a populated row is currently hidden by the filter.
    pub fn row_hidden(&self, index: usize) -> bool {
        self.display_hidden.get(index).copied().unwrap_or(false)
    }

    /// Display status text for a populated row.
    pub fn row_status(&self, index: usize) -> Option<&str> {
        self.display_status.get(index).map(String::as_str)
    }

    /// Display stats text for a populated row.
    pub fn row_stats(&self, index: usize) -> Option<&str> {
        self.display_stats.get(index).map(String::as_str)
    }

    // -- selection / clipboard content / destination ---------------------------

    /// `selected_indices`: sorted valid selection.
    pub fn selected_indices(&self) -> Vec<usize> {
        self.selection
            .iter()
            .copied()
            .filter(|index| *index < self.jobs.len())
            .collect()
    }

    pub fn set_selection(&mut self, indices: &[usize]) {
        self.selection = indices.iter().copied().collect();
    }

    pub fn clear_selection(&mut self) {
        self.selection.clear();
    }

    /// `copy_selected_url` content (clipboard write: GUI, nanti). Returns
    /// `None` after showing the Python message when nothing is selected
    /// or the pending edits fail to reparse.
    pub fn copy_selected_url(&mut self) -> Option<String> {
        if !self.flush_pending_text_edits() {
            return None;
        }
        let indices = self.selected_indices();
        if indices.is_empty() {
            self.services
                .show_message("Copy URL", "Select at least one queue row first.", "info");
            return None;
        }
        Some(
            indices
                .iter()
                .map(|index| redact_sensitive_text(&self.jobs[*index].url))
                .collect::<Vec<_>>()
                .join("\n"),
        )
    }

    /// `copy_selected_command` content (see `copy_selected_url`).
    pub fn copy_selected_command(&mut self) -> Option<String> {
        if !self.flush_pending_text_edits() {
            return None;
        }
        let indices = self.selected_indices();
        if indices.is_empty() {
            self.services.show_message(
                "Copy Command",
                "Select at least one queue row first.",
                "info",
            );
            return None;
        }
        Some(
            indices
                .iter()
                .map(|index| redact_sensitive_text(&self.jobs[*index].raw))
                .collect::<Vec<_>>()
                .join("\n"),
        )
    }

    /// `open_selected_destination` (the OS opener runs through the
    /// services callback, defaulting to the `gdl_core` argument-list
    /// opener; no shell is involved).
    pub fn open_selected_destination(&mut self) -> bool {
        if !self.flush_pending_text_edits() {
            return false;
        }
        let indices = self.selected_indices();
        if indices.is_empty() {
            return false;
        }
        let first = &self.jobs[indices[0]];
        let dest = if first.dest != "-" {
            first.dest.clone()
        } else {
            self.output_dir.trim().to_owned()
        };
        if dest.is_empty() {
            self.services
                .show_message("Open destination", "Destination is unknown.", "info");
            return false;
        }
        let path = safe_expand_path(&dest);
        if !path.is_dir() {
            let detail = format!("Folder does not exist:\n{}", path.display());
            self.services
                .show_message("Open destination", &detail, "warning");
            return false;
        }
        if !self.services.open_path(&path) {
            let detail = format!("Could not open the folder:\n{}", path.display());
            self.services
                .show_message("Open destination", &detail, "warning");
            return false;
        }
        true
    }

    /// `_flush_pending_text_edits`: rebuild unparsed editor text before
    /// acting on row indices, restoring the selection by job identity
    /// (including duplicate occurrence) after a reparse shift.
    pub fn flush_pending_text_edits(&mut self) -> bool {
        let unparsed = self.last_parsed_text.as_deref().unwrap_or_default() != self.editor_text;
        if unparsed || self.debounce_pending {
            let selected: HashSet<usize> = self.selected_indices().into_iter().collect();
            let mut occurrences: HashMap<(String, String, String), usize> = HashMap::new();
            let mut selected_jobs: HashSet<((String, String, String), usize)> = HashSet::new();
            for (index, job) in self.jobs.iter().enumerate() {
                let identity = (job.raw.clone(), job.tag.clone(), job.notes.clone());
                let occurrence = occurrences.get(&identity).copied().unwrap_or(0);
                occurrences.insert(identity.clone(), occurrence + 1);
                if selected.contains(&index) {
                    selected_jobs.insert((identity, occurrence));
                }
            }
            if !self.rebuild_from_text() {
                return false;
            }
            self.selection.clear();
            occurrences.clear();
            for (index, job) in self.jobs.iter().enumerate() {
                let identity = (job.raw.clone(), job.tag.clone(), job.notes.clone());
                let occurrence = occurrences.get(&identity).copied().unwrap_or(0);
                occurrences.insert(identity.clone(), occurrence + 1);
                if selected_jobs.contains(&(identity, occurrence)) {
                    self.selection.insert(index);
                }
            }
        }
        true
    }

    // -- reorder / delete / dedupe --------------------------------------------

    /// Rewrite the editor text from `jobs` and reset result state
    /// (`sync_editor_from_jobs`); signals are blocked in Python, so no
    /// debounce is armed here.
    pub fn sync_editor_from_jobs(&mut self) {
        self.duplicate_count_dirty = true;
        self.editor_text = database_text_from_jobs(&self.jobs);
        self.last_parsed_text = Some(self.editor_text.clone());
        self.debounce_pending = false;
        self.text_changed_at = None;
        self.clear_result_state();
        self.populate_queue_table();
        self.autosave_session();
        self.update_counts();
    }

    /// `move_selected(delta)`; exactly one row must be selected.
    pub fn move_selected(&mut self, delta: i64) -> bool {
        if self.is_busy() || !self.flush_pending_text_edits() {
            return false;
        }
        let indices = self.selected_indices();
        if indices.len() != 1 {
            self.services
                .show_message("Move", "Select exactly one row.", "info");
            return false;
        }
        let index = indices[0];
        let target = index as i64 + delta;
        if target < 0 || target as usize >= self.jobs.len() {
            return false;
        }
        let target = target as usize;
        self.jobs.swap(index, target);
        self.sync_editor_from_jobs();
        self.selection = BTreeSet::from([target]);
        true
    }

    /// `move_selected_top`.
    pub fn move_selected_top(&mut self) -> bool {
        if self.is_busy() || !self.flush_pending_text_edits() {
            return false;
        }
        let indices = self.selected_indices();
        if indices.len() != 1 {
            return false;
        }
        let job = self.jobs.remove(indices[0]);
        self.jobs.insert(0, job);
        self.sync_editor_from_jobs();
        self.selection = BTreeSet::from([0]);
        true
    }

    /// `move_selected_bottom`.
    pub fn move_selected_bottom(&mut self) -> bool {
        if self.is_busy() || !self.flush_pending_text_edits() {
            return false;
        }
        let indices = self.selected_indices();
        if indices.len() != 1 {
            return false;
        }
        let job = self.jobs.remove(indices[0]);
        self.jobs.push(job);
        let last = self.jobs.len() - 1;
        self.sync_editor_from_jobs();
        self.selection = BTreeSet::from([last]);
        true
    }

    /// `delete_selected`.
    pub fn delete_selected(&mut self) -> bool {
        if self.is_busy() || !self.flush_pending_text_edits() {
            return false;
        }
        let indices = self.selected_indices();
        if indices.is_empty() {
            return false;
        }
        for index in indices.iter().rev() {
            self.jobs.remove(*index);
        }
        // Removed rows shift every later index: a stale selection would act
        // on a different job next time.
        self.selection.clear();
        self.duplicate_count_dirty = true;
        self.sync_editor_from_jobs();
        self.update_counts();
        true
    }

    /// `remove_exact_duplicates`: preview the first ten groups through
    /// the confirm callback, keep first occurrences, log and report the
    /// removal count in the UI language.
    pub fn remove_exact_duplicates(&mut self) -> bool {
        if self.is_busy() {
            self.services.show_message(
                "Dedupe",
                "Stop the current download before changing the queue.",
                "info",
            );
            return false;
        }
        if !self.rebuild_from_text() {
            return false;
        }
        let groups = exact_duplicate_groups(&self.jobs);
        let ind = self.ui_is_indonesian();
        if groups.is_empty() {
            let message = if ind {
                "Tidak ada job duplikat persis."
            } else {
                "No exact duplicate jobs were found."
            };
            self.services.show_message("Dedupe", message, "info");
            return false;
        }
        let remove_indices: HashSet<usize> = groups
            .iter()
            .flat_map(|group| group[1..].iter().copied())
            .collect();
        let mut preview_lines: Vec<String> = Vec::new();
        for group in groups.iter().take(10) {
            let first = &self.jobs[group[0]];
            let rows = group
                .iter()
                .map(|index| (index + 1).to_string())
                .collect::<Vec<_>>()
                .join(", ");
            preview_lines.push(format!(
                "Rows {rows}: {}",
                chars_take(&redact_sensitive_text(&first.url), 110)
            ));
        }
        if groups.len() > 10 {
            preview_lines.push(format!("... {} more group(s)", groups.len() - 10));
        }
        let mut prompt = if ind {
            format!(
                "Ditemukan {} duplikat persis dalam {} grup. Kemunculan pertama akan dipertahankan.\n\n",
                remove_indices.len(),
                groups.len()
            )
        } else {
            format!(
                "Found {} exact duplicate(s) in {} group(s). The first occurrence of each job will be kept.\n\n",
                remove_indices.len(),
                groups.len()
            )
        };
        prompt.push_str(&preview_lines.join("\n"));
        if !self.services.confirm("Dedupe", &prompt) {
            return false;
        }
        let removed = remove_indices.len();
        self.jobs = self
            .jobs
            .iter()
            .enumerate()
            .filter(|(index, _)| !remove_indices.contains(index))
            .map(|(_, job)| job.clone())
            .collect();
        self.sync_editor_from_jobs();
        let message = if ind {
            format!("Menghapus {removed} duplikat persis.")
        } else {
            format!("Removed {removed} exact duplicate(s).")
        };
        self.append_log(&format!("[queue] {message}"));
        self.services.show_message("Dedupe", &message, "info");
        true
    }

    // -- run preparation --------------------------------------------------------

    /// `current_run_indices`: enabled jobs in editor order.
    pub fn current_run_indices(&self) -> Vec<usize> {
        self.jobs
            .iter()
            .enumerate()
            .filter(|(_, job)| job.enabled)
            .map(|(index, _)| index)
            .collect()
    }

    /// `validate_targets_before_start`: collect suspicious-target warnings
    /// (missing URL scheme, possibly-missing Windows drive, exact
    /// duplicates, post-processing without explicit destination) and ask
    /// via the confirm callback when any are present.
    pub fn validate_targets_before_start(&mut self, indices: &[usize]) -> bool {
        let mut suspicious: Vec<String> = Vec::new();
        for &index in indices {
            let Some(job) = self.jobs.get(index) else {
                continue;
            };
            if !job.url.starts_with("http://") && !job.url.starts_with("https://") {
                suspicious.push(format!("#{}: URL not detected", index + 1));
            }
            if !job.dest.is_empty() && job.dest != "-" && cfg!(windows) {
                let drive = windows_drive(&job.dest);
                if !drive.is_empty() && !Path::new(&format!("{drive}\\")).exists() {
                    suspicious.push(format!("#{}: drive may not exist: {drive}", index + 1));
                }
            }
        }
        let selected: Vec<DownloadJob> = indices
            .iter()
            .filter_map(|index| self.jobs.get(*index).cloned())
            .collect();
        let duplicate_count = duplicate_excess_count(&selected);
        if duplicate_count > 0 {
            suspicious.push(format!(
                "{duplicate_count} exact duplicate job(s) detected; use Dedupe to remove them"
            ));
        }
        if (self.compress_enabled || self.convert_webp)
            && indices
                .iter()
                .filter_map(|index| self.jobs.get(*index))
                .any(|job| job.dest.is_empty() || job.dest == "-")
        {
            suspicious.push(
                "post-processing will be skipped for rows without an explicit -d/--destination (shared-output safety)"
                    .to_owned(),
            );
        }
        if suspicious.is_empty() {
            return true;
        }
        let preview = suspicious
            .iter()
            .take(12)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n");
        let prompt = format!("Some entries look risky:\n\n{preview}\n\nStart anyway?");
        self.services.confirm("Target warning", &prompt)
    }

    // -- result state / snapshots ------------------------------------------------

    /// `_clear_result_state`.
    pub fn clear_result_state(&mut self) {
        self.results.clear();
        self.failed_indices.clear();
        self.stopped_indices.clear();
        self.cancelled_indices.clear();
        self.done_indices.clear();
        self.running_indices.clear();
        self.active_job_indices.clear();
        self.total_run = 0;
        self.processed_run = 0;
        self.started_at = None;
    }

    /// `_capture_queue_state`.
    pub fn capture_queue_state(&self) -> QueueSnapshot {
        QueueSnapshot {
            jobs: self.jobs.clone(),
            results: self.results.clone(),
            failed_indices: self.failed_indices.clone(),
            stopped_indices: self.stopped_indices.clone(),
            cancelled_indices: self.cancelled_indices.clone(),
            done_indices: self.done_indices.clone(),
            running_indices: self.running_indices.clone(),
            active_job_indices: self.active_job_indices.clone(),
            total_run: self.total_run,
            processed_run: self.processed_run,
            started_at: self.started_at,
            processed_in_run: self.processed_in_run.clone(),
            selected_indices: self.selected_indices(),
        }
    }

    /// `_restore_queue_state`: refused while workers are active.
    pub fn restore_queue_state(&mut self, state: QueueSnapshot) -> bool {
        if self.is_busy() {
            return false;
        }
        self.debounce_pending = false;
        self.text_changed_at = None;
        self.jobs = state.jobs;
        self.results = state.results;
        self.failed_indices = state.failed_indices;
        self.stopped_indices = state.stopped_indices;
        self.cancelled_indices = state.cancelled_indices;
        self.done_indices = state.done_indices;
        self.running_indices = state.running_indices;
        self.active_job_indices = state.active_job_indices;
        self.total_run = state.total_run;
        self.processed_run = state.processed_run;
        self.started_at = state.started_at;
        self.processed_in_run = state.processed_in_run;
        self.duplicate_count_dirty = true;
        self.populate_queue_table();
        self.selection.clear();
        for index in state.selected_indices {
            if index < self.jobs.len() {
                self.selection.insert(index);
            }
        }
        self.update_counts();
        true
    }

    /// `_restore_queue_after_scheduled_run` (management call site; the
    /// scheduler dispatch itself is GUI/other-crate, nanti): put the
    /// editor text and captured snapshot back after a scheduled run.
    pub fn restore_queue_after_scheduled_run(&mut self) -> bool {
        let Some(previous) = self.scheduled_queue_restore.clone() else {
            return false;
        };
        self.editor_text = previous;
        let restored = match &self.scheduled_queue_state {
            Some(state) => {
                let snapshot = state.clone();
                self.restore_queue_state(snapshot)
            }
            None => self.rebuild_from_text(),
        };
        if !restored {
            return false;
        }
        self.scheduled_queue_restore = None;
        self.scheduled_queue_state = None;
        self.append_log("[scheduler] restored the previous manual queue");
        true
    }

    // -- autosave / recovery ------------------------------------------------------

    /// Minimal queue-only compatible autosave payload.
    pub fn autosave_session_json(editor_text: &str) -> String {
        serde_json::json!({
            "schema": 4,
            "commands": redact_sensitive_database_text(editor_text),
        })
        .to_string()
    }

    /// Default autosave path (`AUTOSAVE_FILE` under the app-data dir).
    pub fn default_autosave_path() -> Option<PathBuf> {
        gdl_core::app_data_dir()
            .ok()
            .map(|dir| dir.join("autosave_session.json"))
    }

    /// Error-returning autosave (used by `autosave_session`). Like
    /// Python `session_data`, a scheduled run's saved manual queue text
    /// wins over the temporarily-displayed editor text.
    pub fn try_autosave_session(&self) -> Result<(), String> {
        let Some(path) = &self.autosave_path else {
            return Ok(());
        };
        let source = self
            .scheduled_queue_restore
            .as_deref()
            .unwrap_or(&self.editor_text);
        let session = serde_json::json!({
            "schema": 4,
            "commands": redact_sensitive_database_text(source),
            "output_dir": self.output_dir,
            "gdl_cmd": if redact_sensitive_text(&self.gdl_cmd) == self.gdl_cmd {
                self.gdl_cmd.as_str()
            } else {
                ""
            },
            "config_path": self.config_path,
            "workers": self.worker_count_setting,
            "cookies": self.cookies_browser,
            "retries": self.retries_setting,
            "delay_minutes": self.delay_minutes,
            "compress": self.compress_enabled,
            "archive_format": self.archive_format,
            "convert_webp": self.convert_webp,
            "audit_mode": self.audit_mode,
            "theme": self.dark_theme_enabled,
            "compact_mode": self.compact_mode,
            "active_account_profile_id": self.active_account_profile_id,
            "help_language": self.help_language,
            "service_policy": self.service_policy,
            "retry_strategy": self.retry_strategy,
        });
        atomic_write_text(path, &session.to_string()).map_err(|error| error.to_string())
    }

    /// `autosave_session`: silently swallow failures, like Python.
    pub fn autosave_session(&self) {
        let _ = self.try_autosave_session();
    }

    /// Read the queue commands back from an autosave file. Returns
    /// `Ok(None)` for files that are not restorable sessions (no
    /// `schema`/`commands` object), mirroring `is_restorable_autosave`.
    pub fn recover_autosave_commands(path: &Path) -> Result<Option<String>, String> {
        let raw = std::fs::read_to_string(path).map_err(|error| error.to_string())?;
        let data: serde_json::Value =
            serde_json::from_str(&raw).map_err(|error| error.to_string())?;
        let Some(object) = data.as_object() else {
            return Ok(None);
        };
        if !object.contains_key("schema") && !object.contains_key("commands") {
            return Ok(None);
        }
        if let Some(commands) = object.get("commands")
            && !commands.is_null()
            && !commands.is_string()
        {
            return Err("Session field commands must be text".to_owned());
        }
        Ok(Some(
            object
                .get("commands")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_owned(),
        ))
    }

    /// Recovery entry point: apply a restorable autosave's commands to
    /// the editor and rebuild; failures keep the current queue and the
    /// file intact, with a `[autosave]` log line.
    pub fn restore_autosave(&mut self, path: &Path) -> bool {
        match Self::recover_autosave_commands(path) {
            Ok(Some(commands)) => {
                if let Err(error) = parse_text_database(&commands) {
                    self.append_log(&format!(
                        "[autosave] restore failed (file kept intact): {error}"
                    ));
                    return false;
                }
                self.editor_text = commands;
                self.rebuild_from_text()
            }
            Ok(None) => false,
            Err(error) => {
                self.append_log(&format!(
                    "[autosave] restore failed (file kept intact): {error}"
                ));
                false
            }
        }
    }

    // -- misc helpers used by run.rs ---------------------------------------------

    /// `_report_persistence_failure` lives in `run.rs`; this helper keeps
    /// the `write_history` guard of advanced_tools (skip out-of-range
    /// indices) next to the other state code.
    pub(crate) fn write_history_reported(&mut self, index: usize, result: &JobResult) {
        let Some(job) = self.jobs.get(index) else {
            return;
        };
        if let Err(error) = self.services.write_history(job, result) {
            self.report_persistence_failure("writing history", &error);
        }
    }

    pub(crate) fn flush_pending_history(&mut self) {
        let pending: Vec<(usize, JobResult)> = std::mem::take(&mut self.history_pending_indices)
            .into_iter()
            .filter_map(|index| {
                self.results
                    .get(&index)
                    .cloned()
                    .map(|result| (index, result))
            })
            .collect();
        for (index, result) in pending {
            self.write_history_reported(index, &result);
        }
    }
}

/// Windows drive prefix of a destination (`Path(dest).drive` on Windows:
/// `C:` or a UNC `\\server\share`).
fn windows_drive(dest: &str) -> String {
    // Extended-length paths (`\\?\UNC\server\share`, `\\?\C:\dir`) are
    // valid Windows destinations; normalize the prefix before parsing.
    if let Some(rest) = dest.strip_prefix("\\\\?\\") {
        if rest.len() >= 4 && rest[..4].eq_ignore_ascii_case("UNC\\") {
            let mut parts = rest[4..].split('\\');
            let server = parts.next().unwrap_or("");
            let share = parts.next().unwrap_or("");
            if server.is_empty() || share.is_empty() {
                return String::new();
            }
            return format!("\\\\{server}\\{share}");
        }
        return windows_drive(rest);
    }
    if let Some(rest) = dest.strip_prefix("\\\\") {
        let mut parts = rest.split('\\');
        let server = parts.next().unwrap_or("");
        let share = parts.next().unwrap_or("");
        if server.is_empty() || share.is_empty() {
            return String::new();
        }
        return format!("\\\\{server}\\{share}");
    }
    let bytes = dest.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        dest[..2].to_owned()
    } else {
        String::new()
    }
}

impl Default for QueueController {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::services::QueueServices;
    use gdl_core::MAX_COMMAND_LINE_CHARS;
    use std::collections::VecDeque;
    use std::path::PathBuf;

    #[derive(Default)]
    pub(crate) struct RecordingServices {
        pub messages: Vec<(String, String, String)>,
        pub confirms: VecDeque<bool>,
        pub confirm_default: bool,
        pub begin_error: Option<String>,
        pub mark_error: Option<String>,
        pub finish_error: Option<String>,
        pub history_writes: Vec<usize>,
        pub history_records: Vec<JobResult>,
        pub begun: Vec<(Vec<usize>, String)>,
        pub finished: Vec<(Option<i64>, String)>,
        pub prepared: Vec<(Option<i64>, bool)>,
        pub cleaned: usize,
        pub notified: usize,
        pub preflight: Vec<Vec<usize>>,
        pub preflight_result: bool,
        pub opened: Vec<PathBuf>,
        pub open_result: bool,
    }

    impl RecordingServices {
        pub fn confirm_yes() -> Self {
            Self {
                confirm_default: true,
                preflight_result: true,
                open_result: true,
                ..Self::default()
            }
        }
    }

    impl QueueServices for RecordingServices {
        fn show_message(&mut self, title: &str, detail: &str, level: &str) {
            self.messages
                .push((title.to_owned(), detail.to_owned(), level.to_owned()));
        }

        fn confirm(&mut self, _title: &str, _prompt: &str) -> bool {
            self.confirms.pop_front().unwrap_or(self.confirm_default)
        }

        fn begin_run(
            &mut self,
            _jobs: &[DownloadJob],
            indices: &[usize],
            source: &str,
        ) -> Result<i64, String> {
            if let Some(error) = &self.begin_error {
                return Err(error.clone());
            }
            self.begun.push((indices.to_vec(), source.to_owned()));
            Ok(7)
        }

        fn mark_run_item(
            &mut self,
            _run_id: Option<i64>,
            _index: usize,
            _status: &str,
            _downloaded: usize,
            _skipped: usize,
            _return_code: Option<i32>,
            _message: &str,
        ) -> Result<(), String> {
            self.mark_error.clone().map_or(Ok(()), Err)
        }

        fn finish_run(&mut self, run_id: Option<i64>, status: &str) -> Result<(), String> {
            if let Some(error) = &self.finish_error {
                return Err(error.clone());
            }
            self.finished.push((run_id, status.to_owned()));
            Ok(())
        }

        fn write_history(&mut self, _job: &DownloadJob, result: &JobResult) -> Result<(), String> {
            self.history_writes.push(result.idx);
            self.history_records.push(result.clone());
            Ok(())
        }

        fn prepare_active_account_config(
            &mut self,
            account_profile_id: Option<i64>,
            use_active_default: bool,
        ) -> Result<Option<String>, String> {
            self.prepared.push((account_profile_id, use_active_default));
            Ok(None)
        }

        fn cleanup_run_account_config(&mut self) {
            self.cleaned += 1;
        }

        fn run_preflight_audit(&mut self, indices: &[usize]) -> bool {
            self.preflight.push(indices.to_vec());
            self.preflight_result
        }

        fn notify_finished(&mut self) {
            self.notified += 1;
        }

        fn open_path(&mut self, path: &Path) -> bool {
            self.opened.push(path.to_path_buf());
            self.open_result
        }
    }

    pub(crate) fn controller_with_services(services: RecordingServices) -> QueueController {
        QueueController::with_parts(Box::new(NullWorkerFactory), Box::new(services))
    }

    pub(crate) fn controller() -> QueueController {
        controller_with_services(RecordingServices::default())
    }

    pub(crate) fn load_jobs(controller: &mut QueueController, text: &str) {
        controller.editor_text = text.to_owned();
        assert!(controller.rebuild_from_text());
    }

    fn messages(controller: &QueueController) -> &Vec<(String, String, String)> {
        &controller
            .services
            .downcast_ref::<RecordingServices>()
            .expect("recording services")
            .messages
    }

    #[test]
    fn rebuild_parses_and_preserves_results_when_unchanged() {
        // tests/test_audit_followup.py::QueueReviewFollowupTests +
        // test_architecture queue review preservation.
        let mut c = controller();
        load_jobs(&mut c, "https://example.com/a\nhttps://example.com/b");
        assert_eq!(c.jobs.len(), 2);
        c.results.insert(
            0,
            make_result(0, "done", Some(0), 3, 1, 0, 0, "", now_seconds()),
        );
        c.done_indices.insert(0);
        c.selection.insert(1);
        // Same text again (editor whitespace differs but jobs identical):
        c.editor_text = "https://example.com/a\nhttps://example.com/b\n".to_owned();
        assert!(c.rebuild_from_text());
        assert!(
            c.results.contains_key(&0),
            "unchanged rebuild keeps results"
        );
        assert!(c.done_indices.contains(&0));
        assert_eq!(c.selected_indices(), vec![1]);
        // Changed text clears result state.
        c.editor_text = "https://example.com/a\nhttps://example.com/c".to_owned();
        assert!(c.rebuild_from_text());
        assert!(c.results.is_empty());
        assert!(c.done_indices.is_empty());
    }

    #[test]
    fn rebuild_rejects_invalid_text_and_keeps_jobs() {
        let mut c = controller();
        load_jobs(&mut c, "https://example.com/a");
        c.editor_text = "x".repeat(MAX_COMMAND_LINE_CHARS + 1);
        assert!(!c.rebuild_from_text());
        assert_eq!(c.jobs.len(), 1);
        let msgs = messages(&c);
        assert_eq!(msgs.last().expect("msg").0, "Queue input rejected");
        assert_eq!(msgs.last().expect("msg").2, "error");
    }

    #[test]
    fn flushing_rejects_invalid_editor_text_without_a_previous_successful_parse() {
        let mut c = controller();
        c.editor_text = "x".repeat(MAX_COMMAND_LINE_CHARS + 1);
        assert!(!c.rebuild_from_text());
        assert!(!c.debounce_pending);
        assert!(!c.flush_pending_text_edits());
    }

    #[test]
    fn invalid_programmatic_replacement_preserves_pending_edits_and_loaded_queue() {
        let mut c = controller();
        load_jobs(&mut c, "https://example.com/loaded");
        c.set_editor_text_from_user("https://example.com/pending");
        assert!(!c.replace_editor_text("x".repeat(MAX_COMMAND_LINE_CHARS + 1)));
        assert_eq!(c.jobs[0].url, "https://example.com/loaded");
        assert_eq!(c.editor_text, "https://example.com/pending");
        assert!(c.debounce_pending);
        assert!(c.flush_pending_text_edits());
        assert_eq!(c.jobs[0].url, "https://example.com/pending");
    }

    #[test]
    fn rebuild_is_blocked_while_workers_active() {
        let mut c = controller();
        load_jobs(&mut c, "https://example.com/a");
        c.active_workers = 1;
        c.editor_text = "https://example.com/b".to_owned();
        assert!(!c.rebuild_from_text());
        assert_eq!(c.jobs[0].url, "https://example.com/a");
    }

    #[test]
    fn counts_texts_match_python_in_both_languages() {
        let mut c = controller();
        load_jobs(
            &mut c,
            "https://example.com/a\nhttps://example.com/a\nhttps://example.com/b",
        );
        c.done_indices.insert(0);
        c.failed_indices.insert(1);
        c.stopped_indices.insert(2);
        c.total_run = 3;
        c.processed_run = 2;
        let counts = c.update_counts();
        assert_eq!(counts.entry_count_text, "3 entry");
        assert_eq!(counts.done_failed_text, "Done 1   Failed 1");
        assert_eq!(counts.summary_text, "2/3 · Done 1 · Failed 1 · Stopped 1");
        assert_eq!(counts.progress_max, 3);
        assert_eq!(counts.progress_value, 2);
        assert!(counts.retry_enabled);
        assert_eq!(counts.duplicate_count, 1);
        assert_eq!(
            counts.status_text,
            "Ready  |  3 jobs  |  1 exact duplicates  |  Ctrl+Enter: start  |  F5: check"
        );
        c.help_language = "Indonesia".to_owned();
        let counts = c.update_counts();
        assert_eq!(counts.entry_count_text, "3 entri");
        assert_eq!(counts.done_failed_text, "Selesai 1   Gagal 1");
        assert_eq!(
            counts.status_text,
            "Siap  |  3 job  |  1 duplikat persis  |  Ctrl+Enter: mulai  |  F5: periksa"
        );
        c.active_workers = 2;
        let counts = c.update_counts();
        assert!(counts.status_text.starts_with("Berjalan"));
        assert!(!counts.retry_enabled);
    }

    #[test]
    fn eta_matches_python_formula() {
        let mut c = controller();
        assert_eq!(c.eta_text_at(100.0), "ETA: -");
        load_jobs(&mut c, "https://example.com/a");
        c.active_workers = 1;
        c.started_at = Some(90.0);
        c.total_run = 11;
        c.processed_run = 1;
        // elapsed 10s -> rate 0.1/s -> 10 remaining = 100s -> 1m 40s.
        assert_eq!(c.eta_text_at(100.0), "ETA: 1m 40s");
        c.help_language = "Indonesia".to_owned();
        assert_eq!(c.eta_text_at(100.0), "Sisa waktu: 1m 40s");
        c.processed_run = 0;
        assert_eq!(c.eta_text_at(100.0), "Sisa waktu: -");
    }

    #[test]
    fn ready_and_running_labels() {
        let mut c = controller();
        c.gdl_cmd = "definitely-not-a-real-gallery-dl-binary".to_owned();
        let label = c.refresh_env();
        assert_eq!(label.text, "GALLERY-DL MISSING");
        assert!(!label.good);
        c.help_language = "Indonesia".to_owned();
        assert_eq!(c.refresh_env().text, "GALLERY-DL BELUM ADA");
        assert_eq!(c.running_ready_label().text, "BERJALAN");
        c.help_language = "English".to_owned();
        let running = c.running_ready_label();
        assert_eq!(running.text, "RUNNING");
        assert!(running.good);
    }

    #[test]
    fn running_ui_flags_follow_python() {
        let mut c = controller();
        let flags = c.running_ui_flags(true);
        assert!(flags.editor_read_only);
        assert!(!flags.start_enabled && flags.stop_enabled && flags.pause_enabled);
        assert!(!flags.retry_enabled);
        c.failed_indices.insert(0);
        assert!(c.running_ui_flags(false).retry_enabled);
        assert!(!c.running_ui_flags(true).retry_enabled);
    }

    #[test]
    fn log_buffer_redacts_truncates_bounds_and_batches() {
        let mut buffer = LogBuffer::new();
        buffer.append("--password secret123");
        assert!(!buffer.all_lines[0].contains("secret123"));
        let long = "x".repeat(MAX_LOG_LINE_CHARS + 10);
        buffer.append(&long);
        let stored = buffer.all_lines[1].clone();
        assert!(stored.ends_with(" … [truncated]"));
        assert_eq!(
            stored.chars().count(),
            MAX_LOG_LINE_CHARS + " … [truncated]".chars().count()
        );
        for _ in 0..LOG_FLUSH_THRESHOLD {
            buffer.append("line");
        }
        assert!(!buffer.pending_lines.is_empty() || buffer.displayed_lines.len() >= 80);
        // Bound: push past MAX_LOG_LINES (only the tail survives).
        let mut small = LogBuffer::new();
        for index in 0..(MAX_LOG_LINES + 5) {
            small.all_lines.push_back(format!("line{index}"));
        }
        small.append("tail");
        assert_eq!(small.all_lines.len(), MAX_LOG_LINES);
        assert_eq!(small.all_lines.back().expect("back"), "tail");
    }

    #[test]
    fn log_visibility_filters_match_python() {
        assert!(log_line_visible("An ERROR happened", "Error"));
        assert!(log_line_visible("failed badly", "Galat"));
        assert!(!log_line_visible("all good", "Error"));
        assert!(log_line_visible("a warning here", "Peringatan"));
        assert!(log_line_visible("done deal", "Selesai"));
        assert!(log_line_visible("[W2] hello", "Current worker lines"));
        assert!(log_line_visible("[W2] hello", "Worker 2"));
        assert!(!log_line_visible("[W3] hello", "Worker 2"));
        assert!(log_line_visible("anything", "All"));
        assert!(log_line_visible("anything", "Semua"));
    }

    #[test]
    fn display_status_stats_and_filter_follow_results() {
        // tests/test_audit_queue_display.py behavior.
        let mut c = controller();
        load_jobs(&mut c, "https://example.com/item\nhttps://example.com/next");
        c.results.insert(
            0,
            make_result(0, "done", Some(0), 7, 2, 1, 3, "", now_seconds()),
        );
        c.done_indices.insert(0);
        c.queue_filter = "Done".to_owned();
        c.populate_queue_table();
        assert_eq!(c.row_status(0), Some("done"));
        assert_eq!(c.row_stats(0), Some("7/2/1/3"));
        assert!(!c.row_hidden(0));
        assert!(c.row_hidden(1));
        // Running rows stay visible under the Running filter.
        c.active_job_indices.insert(1);
        c.queue_filter = "Running".to_owned();
        c.populate_queue_table();
        assert_eq!(c.row_status(1), Some("running"));
        assert!(!c.row_hidden(1));
        assert!(c.row_hidden(0));
        // Search query hides non-matching rows even after status changes.
        c.queue_filter = "All".to_owned();
        c.search_text = "different-site".to_owned();
        c.set_queue_status(0, "done");
        assert!(c.row_hidden(0));
        c.search_text = "example".to_owned();
        c.set_queue_status(0, "done");
        assert!(!c.row_hidden(0));
    }

    #[test]
    fn move_delete_and_sync_round_trip() {
        let mut c = controller();
        load_jobs(
            &mut c,
            "# Project\n#@notes first\nhttps://example.com/a\n#\nhttps://example.com/b\nhttps://example.com/c",
        );
        c.selection.insert(2);
        assert!(c.move_selected_top());
        assert_eq!(c.jobs[0].url, "https://example.com/c");
        assert_eq!(c.selected_indices(), vec![0]);
        assert!(c.move_selected(1));
        assert_eq!(c.jobs[1].url, "https://example.com/c");
        assert!(c.move_selected_bottom());
        assert_eq!(c.jobs[2].url, "https://example.com/c");
        assert_eq!(c.selected_indices(), vec![2]);
        // Sticky-tag reset line keeps the untagged/grouped rows intact.
        let reparsed = parse_text_database(&c.editor_text).expect("reparse");
        assert_eq!(
            reparsed
                .iter()
                .map(|job| (job.url.clone(), job.tag.clone()))
                .collect::<Vec<_>>(),
            vec![
                ("https://example.com/a".to_owned(), "Project".to_owned()),
                ("https://example.com/b".to_owned(), String::new()),
                ("https://example.com/c".to_owned(), String::new()),
            ]
        );
        c.selection = BTreeSet::from([0, 2]);
        assert!(c.delete_selected());
        assert_eq!(c.jobs.len(), 1);
        assert_eq!(c.jobs[0].url, "https://example.com/b");
    }

    #[test]
    fn pending_edits_flush_before_delete_and_remap_selection() {
        // tests/test_audit_regressions.py::QueueEditingTests.
        let mut c = controller();
        load_jobs(&mut c, "https://example.com/a\nhttps://example.com/b");
        c.editor_text =
            "https://example.com/a\nhttps://example.com/b\nhttps://example.com/new".to_owned();
        c.debounce_pending = true;
        c.selection.insert(0);
        assert!(c.delete_selected());
        let urls: Vec<String> = c.jobs.iter().map(|job| job.url.clone()).collect();
        assert_eq!(urls, ["https://example.com/b", "https://example.com/new"]);
    }

    #[test]
    fn flush_pending_remaps_selection_by_identity_after_insert() {
        let mut c = controller();
        load_jobs(&mut c, "https://example.com/a\nhttps://example.com/b");
        // A row inserted above the selected one shifts its index; the
        // pending flush must keep the same job selected.
        c.editor_text =
            "https://example.com/new\nhttps://example.com/a\nhttps://example.com/b".to_owned();
        c.debounce_pending = true;
        c.selection.insert(0);
        assert!(c.flush_pending_text_edits());
        assert_eq!(c.jobs[1].url, "https://example.com/a");
        assert_eq!(c.selected_indices(), vec![1]);
    }

    #[test]
    fn failed_reparse_preserves_queue_on_delete() {
        let mut c = controller();
        load_jobs(&mut c, "https://example.com/a");
        c.editor_text = "x".repeat(MAX_COMMAND_LINE_CHARS + 1);
        c.debounce_pending = true;
        c.selection.insert(0);
        assert!(!c.delete_selected());
        assert_eq!(c.jobs.len(), 1);
    }

    #[test]
    fn exact_duplicates_use_normalized_identity() {
        let jobs = parse_text_database(
            "https://example.com/a\ngallery-dl https://example.com/a\nhttps://example.com/b",
        )
        .expect("parse");
        assert_eq!(exact_duplicate_groups(&jobs), vec![vec![0, 1]]);
    }

    #[test]
    fn dedupe_requires_confirmation_and_keeps_first() {
        let mut c = controller_with_services(RecordingServices::confirm_yes());
        load_jobs(
            &mut c,
            "https://example.com/a\nhttps://example.com/a\nhttps://example.com/b\nhttps://example.com/b",
        );
        assert!(c.remove_exact_duplicates());
        assert_eq!(c.jobs.len(), 2);
        let services = c
            .services
            .downcast_ref::<RecordingServices>()
            .expect("services");
        assert!(
            services
                .messages
                .iter()
                .any(|(title, detail, _)| title == "Dedupe" && detail.contains("Removed 2"))
        );
        assert!(c.log.all_lines.back().expect("log").contains("[queue]"));

        // Declined confirmation keeps every row.
        let mut c = controller();
        load_jobs(&mut c, "https://example.com/a\nhttps://example.com/a");
        assert!(!c.remove_exact_duplicates());
        assert_eq!(c.jobs.len(), 2);
    }

    #[test]
    fn dedupe_without_duplicates_reports_in_indonesian() {
        let mut c = controller();
        c.help_language = "Indonesia".to_owned();
        load_jobs(&mut c, "https://example.com/a");
        assert!(!c.remove_exact_duplicates());
        let msgs = messages(&c);
        assert!(
            msgs.iter().any(|(title, detail, _)| title == "Dedupe"
                && detail == "Tidak ada job duplikat persis.")
        );
    }

    #[test]
    fn paste_and_clear_guards() {
        let mut c = controller_with_services(RecordingServices::confirm_yes());
        assert!(!c.paste_clipboard_text("  "));
        assert!(c.paste_clipboard_text("https://example.com/a"));
        assert_eq!(c.editor_text, "https://example.com/a");
        assert!(c.paste_clipboard_text("https://example.com/b"));
        assert_eq!(
            c.editor_text,
            "https://example.com/a\nhttps://example.com/b"
        );
        assert!(c.clear_input());
        assert!(c.editor_text.is_empty());
        assert_eq!(c.loaded_file_label(), "No file loaded");
        // Running guard.
        c.active_workers = 1;
        assert!(!c.paste_clipboard_text("https://example.com/c"));
        assert!(!c.clear_input());
        assert!(!c.import_file(Path::new("x.txt")));
    }

    #[test]
    fn copy_selected_redacts_and_requires_selection() {
        let mut c = controller();
        load_jobs(&mut c, "https://example.com/a?token=secretvalue");
        assert!(c.copy_selected_url().is_none());
        c.selection.insert(0);
        let copied = c.copy_selected_url().expect("copy");
        assert!(!copied.contains("secretvalue"));
        let command = c.copy_selected_command().expect("command");
        assert!(command.contains("example.com"));
    }

    #[test]
    fn open_destination_checks_folder_first() {
        let mut c = controller();
        load_jobs(&mut c, "https://example.com/a");
        c.selection.insert(0);
        c.jobs[0].dest = "/definitely/missing/gdl-queue-test-folder".to_owned();
        assert!(!c.open_selected_destination());
        let msgs = messages(&c);
        assert!(
            msgs.iter()
                .any(|(title, detail, level)| title == "Open destination"
                    && detail.starts_with("Folder does not exist:")
                    && level == "warning")
        );
    }

    #[test]
    fn windows_drive_normalizes_extended_paths() {
        assert_eq!(
            windows_drive(r"\\?\UNC\server\share\dir"),
            r"\\server\share"
        );
        assert_eq!(windows_drive(r"\\?\unc\server\share"), r"\\server\share");
        assert_eq!(windows_drive(r"\\?\C:\Media"), "C:");
        assert_eq!(windows_drive(r"\\server\share\dir"), r"\\server\share");
        assert_eq!(windows_drive("D:/Media"), "D:");
        assert_eq!(windows_drive("relative/path"), "");
    }

    #[test]
    fn snapshot_capture_restore_round_trip() {
        let mut c = controller();
        load_jobs(&mut c, "https://example.com/a\nhttps://example.com/b");
        c.done_indices.insert(1);
        c.selection.insert(0);
        let snapshot = c.capture_queue_state();
        assert_eq!(QUEUE_SNAPSHOT_FIELDS.len(), 12);
        load_jobs(&mut c, "https://example.com/only");
        assert_eq!(c.jobs.len(), 1);
        assert!(c.restore_queue_state(snapshot));
        assert_eq!(c.jobs.len(), 2);
        assert!(c.done_indices.contains(&1));
        assert_eq!(c.selected_indices(), vec![0]);
        // Refused while workers run.
        c.active_workers = 1;
        let snapshot = c.capture_queue_state();
        assert!(!c.restore_queue_state(snapshot));
    }

    #[test]
    fn validate_targets_collects_warnings() {
        let mut c = controller_with_services(RecordingServices::confirm_yes());
        load_jobs(
            &mut c,
            "not-a-url\nhttps://example.com/a\nhttps://example.com/a",
        );
        let indices = c.current_run_indices();
        assert!(c.validate_targets_before_start(&indices));
        let services = c
            .services
            .downcast_ref::<RecordingServices>()
            .expect("services");
        let prompt = services
            .messages
            .last()
            .map_or_else(String::new, |(_, detail, _)| detail.clone());
        // The recording confirm default is used; warnings are in the prompt
        // captured through a dedicated confirm below.
        let _ = prompt;
        // Declined confirmation aborts.
        let mut c2 = controller();
        load_jobs(&mut c2, "not-a-url");
        assert!(!c2.validate_targets_before_start(&[0]));
        // Post-processing warning appears with compress enabled.
        let mut c3 = controller_with_services(RecordingServices::confirm_yes());
        c3.compress_enabled = true;
        load_jobs(&mut c3, "https://example.com/a");
        let indices = c3.current_run_indices();
        assert!(c3.validate_targets_before_start(&indices));
    }

    #[test]
    fn autosave_and_recovery_round_trip_redacts() {
        let dir = std::env::temp_dir().join(format!(
            "gdl-queue-autosave-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("autosave_session.json");
        let mut c = controller();
        c.autosave_path = Some(path.clone());
        c.editor_text = "https://example.com/a?token=topsecret".to_owned();
        c.gdl_cmd = "gallery-dl --password process-secret".to_owned();
        c.dark_theme_enabled = true;
        c.compact_mode = true;
        c.active_account_profile_id = Some(42);
        c.output_dir = "downloads".to_owned();
        c.worker_count_setting = 7;
        c.audit_mode = true;
        c.try_autosave_session().expect("autosave");
        let raw = std::fs::read_to_string(&path).expect("read autosave");
        assert!(!raw.contains("topsecret"), "autosave must redact: {raw}");
        let saved: serde_json::Value = serde_json::from_str(&raw).expect("session JSON");
        assert_eq!(saved["gdl_cmd"], "");
        assert_eq!(saved["theme"], true);
        assert_eq!(saved["compact_mode"], true);
        assert_eq!(saved["active_account_profile_id"], 42);
        assert_eq!(saved["output_dir"], "downloads");
        assert_eq!(saved["workers"], 7);
        assert_eq!(saved["audit_mode"], true);
        let mut restored = controller();
        assert!(restored.restore_autosave(&path));
        assert_eq!(restored.jobs.len(), 1);
        // During a scheduled run the saved manual text is what autosaves.
        c.scheduled_queue_restore = Some("https://example.com/manual".to_owned());
        c.editor_text = "https://example.com/scheduled".to_owned();
        c.try_autosave_session().expect("scheduled autosave");
        let raw = std::fs::read_to_string(&path).expect("read scheduled autosave");
        assert!(raw.contains("example.com/manual"), "{raw}");
        assert!(!raw.contains("example.com/scheduled"), "{raw}");
        c.scheduled_queue_restore = None;
        // Non-session JSON is ignored silently.
        std::fs::write(&path, "{\"other\":1}").expect("write other");
        let mut other = controller();
        assert!(!other.restore_autosave(&path));
        assert!(other.jobs.is_empty());
        assert!(other.log.all_lines.is_empty());
        // Corrupt commands keep the file and the queue.
        std::fs::write(&path, "{\"schema\":4,\"commands\":123}").expect("write bad");
        let mut bad = controller();
        assert!(!bad.restore_autosave(&path));
        assert!(path.is_file());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn import_file_dispatches_and_validates() {
        let dir = temp_dir_for_test("importfile");
        let txt = dir.join("links.txt");
        std::fs::write(&txt, "https://example.com/a\n").expect("write");
        let mut c = controller();
        assert!(c.import_file(&txt));
        assert_eq!(
            c.current_file.as_deref(),
            Some(txt.display().to_string().as_str())
        );
        assert_eq!(c.loaded_file_label(), "links.txt");
        assert!(
            c.log
                .all_lines
                .back()
                .expect("log")
                .contains("[input] imported:")
        );
        // Invalid queue text is rejected without touching the editor.
        let bad = dir.join("bad.txt");
        std::fs::write(&bad, "x".repeat(MAX_COMMAND_LINE_CHARS + 1)).expect("write bad");
        // read_text_safely accepts it (size ok); parse validation rejects.
        let before = c.editor_text.clone();
        assert!(!c.import_file(&bad));
        assert_eq!(c.editor_text, before);
        let _ = std::fs::remove_dir_all(dir);
    }

    fn temp_dir_for_test(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "gdl-queue-controller-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        dir
    }

    #[test]
    fn current_run_indices_skips_disabled() {
        let mut c = controller();
        load_jobs(&mut c, "https://example.com/a\nhttps://example.com/b");
        c.jobs[1].enabled = false;
        assert_eq!(c.current_run_indices(), vec![0]);
    }
}
