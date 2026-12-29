//! App shell: window creation, controller wiring, callback registration,
//! the modal confirmation state machine, and dispatch of every UI action
//! to its page module (`crate::pages::*`).

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant};

use gdl_core::{DownloadJob, JobResult};
use gdl_queue::services::{PreparedRun, RunPreparation};
use gdl_queue::{QueueController, QueueServices};
use gdl_store::{FeatureStore, ScheduledRun};
use slint::{Color, Timer, TimerMode};

use crate::pages;
use crate::persistence::PersistenceWorker;

#[allow(clippy::unwrap_used)]
mod generated {
    slint::include_modules!();
}
pub use generated::*;

/// Reference screen size for the parity captures in physical pixels at
/// devicePixelRatio 1 (matches `.oc-logs/screens/py/index.md`).
const SCREEN_WIDTH: u32 = 1852;
const SCREEN_HEIGHT: u32 = 1196;

// ---------------------------------------------------------------------------
// Small pure helpers (unit-tested below)
// ---------------------------------------------------------------------------

pub fn engine_mode(args: &[String]) -> bool {
    args.first()
        .is_some_and(|arg| arg == gdl_core::GDL_ENGINE_FLAG)
}

fn external_gallery_dl_command_or(found: Option<String>) -> String {
    found.unwrap_or_else(|| "gallery-dl".to_owned())
}

fn external_gallery_dl_command() -> String {
    external_gallery_dl_command_or(gdl_core::find_gallery_dl_external())
}

/// Hex `#rrggbb` -> Slint colour, with a neutral fallback for bad input.
pub(crate) fn color_from_hex(hex: &str) -> Color {
    let value = hex.trim_start_matches('#');
    let parse = |index: usize| {
        u8::from_str_radix(value.get(index..index + 2).unwrap_or("00"), 16).unwrap_or(0)
    };
    Color::from_rgb_u8(parse(0), parse(2), parse(4))
}

/// Status text -> colour from `STATUS_COLORS` (themes.py / gdl_queue).
pub(crate) fn status_color(status: &str) -> Color {
    color_from_hex(gdl_queue::status_color(status))
}

/// Service name -> colour from `SERVICE_COLORS` (themes.py / gdl_queue).
pub(crate) fn service_color(service: &str) -> Color {
    color_from_hex(gdl_queue::service_color(service))
}

/// UTC `YYYY-MM-DD HH:MM:SS` from epoch seconds (history `occurred_at`).
pub(crate) fn format_utc_timestamp(epoch_seconds: f64) -> String {
    chrono::DateTime::<chrono::Utc>::from_timestamp(epoch_seconds.max(0.0) as i64, 0)
        .map(|time| {
            time.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_default()
}

/// Keyboard shortcuts from `ui_shell._install_shortcuts`, as
/// `(sequence, action id)` pairs.  Slint exposes no global shortcut API, so
/// the GUI surfaces the same bindings in the status/log text and Help.
pub(crate) fn shortcut_bindings() -> [(&'static str, &'static str); 6] {
    [
        ("Ctrl+O", "import"),
        ("Ctrl+S", "save-session"),
        ("Ctrl+Return", "download"),
        ("Ctrl+Shift+P", "preview"),
        ("Ctrl+L", "focus-editor"),
        ("F5", "health"),
    ]
}

pub(crate) fn shortcut_bindings_text() -> String {
    shortcut_bindings()
        .iter()
        .map(|(sequence, _)| *sequence)
        .collect::<Vec<_>>()
        .join("  |  ")
}

/// App data dir (`gdl_core::app_data_dir`), falling back to the current dir.
pub(crate) fn app_dir_path() -> PathBuf {
    gdl_core::app_data_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn migrate_legacy_history(store: &FeatureStore, legacy_path: &Path) -> Result<usize, String> {
    store
        .migrate_jsonl_history(legacy_path)
        .map_err(|error| error.to_string())
}

const SCHEDULE_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_secs(30);
const SESSION_AUTOSAVE_INTERVAL: std::time::Duration = std::time::Duration::from_secs(2);
/// The clipboard is read synchronously from the GUI thread; polling the OS
/// clipboard every 120ms tick is wasteful, once a second is plenty.
const CLIPBOARD_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_secs(1);

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

// ---------------------------------------------------------------------------
// Modal confirmation state (replaces the old auto-yes `confirm()`)
// ---------------------------------------------------------------------------

/// A queued confirmation request from `gdl_queue::QueueServices::confirm`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingConfirm {
    pub title: String,
    pub prompt: String,
    pub resume_action: Option<String>,
}

/// One-shot approval token plus at most one queued request.
///
/// The queue controller calls `confirm()` synchronously and aborts the
/// gated action when it returns `false` (no state has been mutated at any
/// call site: clear-input, dedupe, target-warning and delayed-start all
/// check the answer before acting).  So `request` records the prompt and
/// answers `false`; the app shell then shows the modal `PopupWindow`.
/// Only the popup's Confirm button calls `approve`, which arms exactly one
/// subsequent `request` to answer `true` — the shell then re-runs the
/// original action.  Cancel calls `cancel`, disarms any token and drops
/// the request, so the action never runs.
#[derive(Debug, Default)]
pub(crate) struct ConfirmState {
    pending: VecDeque<PendingConfirm>,
    approved: bool,
    /// The action currently being resumed when a request arrives, stamped
    /// into the queued `PendingConfirm` at request time.  It must not be
    /// inferred later by whoever presents the popup: a confirmation queued
    /// by the schedule poll while another popup is open would otherwise be
    /// labelled with that popup's resume action.
    context: Option<String>,
}

impl ConfirmState {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Controller entry point: consume a one-shot approval if present,
    /// otherwise queue the request (first one wins) and answer "no" so the
    /// gated action aborts until the user confirms in the popup.
    pub(crate) fn request(&mut self, title: &str, prompt: &str) -> bool {
        if self.approved {
            self.approved = false;
            return true;
        }
        self.pending.push_back(PendingConfirm {
            title: title.to_owned(),
            prompt: prompt.to_owned(),
            resume_action: self.context.clone(),
        });
        false
    }

    pub(crate) fn take_pending(&mut self) -> Option<PendingConfirm> {
        self.pending.pop_front()
    }

    /// Popup Confirm: arm exactly one approval for the resumed action.
    pub(crate) fn approve(&mut self) {
        self.approved = true;
    }

    /// Popup Cancel: drop the request and any approval; no action runs.
    pub(crate) fn cancel(&mut self) {
        self.approved = false;
    }

    /// Drop a leftover approval without touching a queued request.  Called
    /// after a resumed action finishes so an unconsumed token (the resumed
    /// action turned out not to call `confirm()` after all) can never
    /// auto-approve a later, unrelated confirmation.
    pub(crate) fn disarm(&mut self) {
        self.approved = false;
    }
}

/// Resume token for a confirmation raised by the delayed-start timer,
/// which has no originating UI action to re-run.
pub(crate) const DELAYED_START_RESUME_ACTION: &str = "delayed-start-now";

/// Context marker for confirmations raised by the scheduled-download poll.
/// They are answered "no" (see `GuiServices::confirm`) because the scheduled
/// queue is restored before the popup could be answered and there is no
/// faithful action to resume on Confirm.
pub(crate) const SCHEDULE_CONFIRM_CONTEXT: &str = "schedule-start";

// ---------------------------------------------------------------------------
// QueueServices implementation backed by the feature store
// ---------------------------------------------------------------------------

pub(crate) struct GuiServices {
    messages: Arc<Mutex<Vec<(String, String, String)>>>,
    persistence: Arc<Mutex<Option<PersistenceWorker>>>,
    confirm: Arc<Mutex<ConfirmState>>,
    account_context: Arc<Mutex<AccountConfigContext>>,
    secret_vault: Arc<gdl_store::SecretVault>,
}

#[derive(Default)]
struct AccountConfigContext {
    config_path: Option<String>,
    active_account_profile_id: Option<i64>,
    runtime_dir: PathBuf,
    run_config_path: Option<PathBuf>,
    scheduled: Option<ScheduledRun>,
    store_initializing: bool,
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

    fn write_db(
        &self,
        operation: &'static str,
        write: impl FnOnce(&FeatureStore) -> Result<(), String> + Send + 'static,
    ) -> Result<(), String> {
        let Some(worker) = lock(&self.persistence).clone() else {
            return Ok(());
        };
        let messages = Arc::clone(&self.messages);
        worker.submit(move |store| {
            if let Err(error) = write(store) {
                let title = format!("Database error {operation}");
                let mut messages = lock(&messages);
                if !messages.iter().any(|(existing, ..)| existing == &title) {
                    messages.push((
                        title,
                        gdl_core::redact_sensitive_text(&error),
                        "error".into(),
                    ));
                }
            }
        })
    }
}

fn job_history_record(job: &DownloadJob, result: &JobResult) -> serde_json::Value {
    serde_json::json!({
        "time": format_utc_timestamp(result.finished_at),
        "status": result.status,
        "service": job.service,
        "id": job.ident,
        "url": job.url,
        "rc": result.rc,
        "error_type": gdl_core::classify_error(&result.message),
        "downloaded": result.downloaded,
        "skipped": result.skipped,
        "message": result.message,
    })
}

impl QueueServices for GuiServices {
    fn show_message(&mut self, title: &str, detail: &str, level: &str) {
        self.push_message(title, detail, level);
    }

    /// Real modal confirmation, deferred (never auto-yes): records the
    /// request in `ConfirmState` and answers "no", which aborts the gated
    /// action cleanly.  The app shell shows the Slint `PopupWindow`; only
    /// its Confirm button arms a one-shot approval and re-runs the action,
    /// while Cancel leaves everything untouched.
    fn confirm(&mut self, title: &str, prompt: &str) -> bool {
        let mut state = lock(&self.confirm);
        if state.context.as_deref() == Some(SCHEDULE_CONFIRM_CONTEXT) {
            drop(state);
            // The scheduled queue has already been replaced/restored by the
            // time a popup could be answered, so there is no honest action to
            // resume.  Answer "no" (the schedule retries at its next due
            // time) and tell the user instead of silently starting the
            // manual queue on Confirm.
            self.push_message(
                title,
                &format!(
                    "{prompt}\n\nThe scheduled start was skipped. Review the queue and start it manually if needed."
                ),
                "warning",
            );
            return false;
        }
        state.request(title, prompt)
    }

    fn prepare_run(
        &mut self,
        jobs: &[DownloadJob],
        indices: &[usize],
        source: &str,
        account_profile_id: Option<i64>,
        use_active_default: bool,
    ) -> RunPreparation {
        let (config_path, runtime_dir, account_id, scheduled) = {
            let mut context = lock(&self.account_context);
            if context.store_initializing {
                return RunPreparation::Ready(Err(
                    "The feature store is still opening. Try again when it is ready.".into(),
                ));
            }
            let account_id = if use_active_default {
                context.active_account_profile_id
            } else {
                account_profile_id
            };
            (
                context.config_path.clone(),
                context.runtime_dir.clone(),
                account_id,
                context.scheduled.take(),
            )
        };
        let Some(worker) = lock(&self.persistence).clone() else {
            return RunPreparation::Ready(if account_id.is_some() || scheduled.is_some() {
                Err("The feature store is unavailable.".into())
            } else {
                Ok(PreparedRun {
                    id: 0,
                    account_config: None,
                })
            });
        };
        let source = source.to_owned();
        let selected: Vec<_> = indices
            .iter()
            .map(|&index| (index, jobs[index].clone()))
            .collect();
        let vault = Arc::clone(&self.secret_vault);
        let context = Arc::clone(&self.account_context);
        match worker.request(move |store| {
            let mut manager = gdl_manage::SecureConfigManager::new(store, &vault, runtime_dir)
                .with_config_path(config_path);
            let path = manager.prepare_active_account_config(account_id, false, false)?;
            let row_count = selected
                .iter()
                .map(|(index, _)| *index)
                .max()
                .map_or(0, |index| index + 1);
            let mut values = vec![serde_json::Value::Null; row_count];
            let mut indices = Vec::with_capacity(selected.len());
            for (index, job) in selected {
                indices.push(index);
                values[index] = serde_json::json!({
                    "raw": job.raw, "url": job.url, "tag": job.tag, "notes": job.notes,
                });
            }
            let result = match scheduled {
                Some(scheduled) => store.begin_scheduled_run(&values, &indices, scheduled),
                None => store.begin_run(&values, &indices, &source),
            };
            match result {
                Ok(id) => {
                    lock(&context).run_config_path.clone_from(&path);
                    Ok(PreparedRun {
                        id,
                        account_config: path.map(|path| path.to_string_lossy().into_owned()),
                    })
                }
                Err(error) => {
                    manager.cleanup_run_account_config();
                    Err(format!("Could not create the run record: {error}"))
                }
            }
        }) {
            Ok(receiver) => RunPreparation::Pending(receiver),
            Err(error) => RunPreparation::Ready(Err(error)),
        }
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
        let (status, message) = (status.to_owned(), message.to_owned());
        self.write_db("saving run item", move |store| {
            store
                .mark_run_item(
                    run_id,
                    index as i64,
                    &status,
                    downloaded as i64,
                    skipped as i64,
                    return_code.map(i64::from),
                    &message,
                )
                .map_err(|e| e.to_string())
        })
    }

    fn finish_run(&mut self, run_id: Option<i64>, status: &str) -> Result<(), String> {
        let status = status.to_owned();
        self.write_db("finalizing run", move |store| {
            store.finish_run(run_id, &status).map_err(|e| e.to_string())
        })
    }

    fn fail_run_start(&mut self, run_id: Option<i64>) -> Result<(), String> {
        self.write_db("recording failed start", move |store| {
            store
                .fail_run_start(
                    run_id,
                    gdl_queue::now_seconds() + gdl_manage::scheduler::SCHEDULE_RETRY_SECONDS,
                )
                .map_err(|error| error.to_string())
        })
    }

    fn update_library_result(
        &mut self,
        url: &str,
        status: &str,
        downloaded: usize,
    ) -> Result<(), String> {
        let (url, status) = (url.to_owned(), status.to_owned());
        self.write_db("updating library", move |store| {
            store
                .update_library_result(&url, &status, downloaded as i64)
                .map_err(|e| e.to_string())
        })
    }

    fn write_history(&mut self, job: &DownloadJob, result: &JobResult) -> Result<(), String> {
        let record = job_history_record(job, result);
        self.write_db("saving history", move |store| {
            store.record_history(&record).map_err(|e| e.to_string())
        })
    }

    fn write_job_outcome(
        &mut self,
        run_id: Option<i64>,
        job: Option<&DownloadJob>,
        result: &JobResult,
        record_history: bool,
    ) -> Result<(), String> {
        let history = job
            .filter(|_| record_history)
            .map(|job| job_history_record(job, result));
        let url = job.map(|job| job.url.clone());
        let result = result.clone();
        self.write_db("saving job outcome", move |store| {
            store
                .write_job_outcome(run_id, url.as_deref(), &result, history.as_ref())
                .map_err(|error| error.to_string())
        })
    }

    fn prepare_active_account_config(
        &mut self,
        account_profile_id: Option<i64>,
        use_active_default: bool,
    ) -> Result<Option<String>, String> {
        let context = lock(&self.account_context);
        if (use_active_default && context.active_account_profile_id.is_some())
            || (!use_active_default && account_profile_id.is_some())
        {
            return Err("Use background run preparation to apply an account profile.".to_owned());
        }
        Ok(None)
    }

    fn cleanup_run_account_config(&mut self) {
        let path = lock(&self.account_context).run_config_path.take();
        if let Some(path) = path {
            let _ = std::fs::remove_file(path);
        }
    }

    fn notify_finished(&mut self) {
        self.push_message("Finished", "Download run finished.", "info");
    }
}

// ---------------------------------------------------------------------------
// Application state
// ---------------------------------------------------------------------------

pub(crate) struct App {
    pub controller: QueueController,
    pub messages: Arc<Mutex<Vec<(String, String, String)>>>,
    pub store: Option<Arc<FeatureStore>>,
    pub(crate) persistence: Option<PersistenceWorker>,
    persistence_slot: Arc<Mutex<Option<PersistenceWorker>>>,
    database_startup: Option<mpsc::Receiver<Result<DatabaseStartup, String>>>,
    recovery_pending: Vec<i64>,
    pub history_requests: pages::history::HistoryRequests,
    pub app_dir: PathBuf,
    pub confirm_state: Arc<Mutex<ConfirmState>>,
    /// UI action to re-run when the confirmation popup is confirmed.
    pub pending_resume: Option<String>,
    pub pending_output_by_tag: Option<(String, String)>,
    pub clipboard_inbox: gdl_manage::ClipboardInbox,
    /// Visible queue row -> real job index (after filtering).
    pub visible_map: Vec<usize>,
    pub selection_anchor: Option<usize>,
    pub models_dirty: bool,
    pub link_builder: pages::link_builder::LinkBuilderState,
    pub manage: pages::manage::ManageState,
    pub secret_vault: Arc<gdl_store::SecretVault>,
    pub active_account_profile_id: Option<i64>,
    // Composer dialog caches (see pages::composer): the active config
    // the proposed config merges into, the loaded-defaults snapshot,
    // checked site presets and the auth-site combo selection.
    pub composer_existing_config: serde_json::Value,
    pub composer_config_error: Option<String>,
    pub composer_loaded_state: Option<gdl_composer::ComposerState>,
    pub composer_selected_sites: std::collections::BTreeSet<String>,
    pub composer_auth_category: String,
    pub composer_auth_method: String,
    // Site Config Studio (stage 2): draft overlay + deletions edited
    // through the four structured editors, and each editor's live
    // state (see pages::composer / pages::editor_*).
    pub composer_studio_config: serde_json::Value,
    pub composer_studio_removals: Vec<Vec<String>>,
    pub composer_studio_site: String,
    pub editor_config_value: Option<pages::editor_config_value::ConfigValueState>,
    pub editor_config_value_target: Option<(String, String)>,
    pub editor_content_filter: Option<pages::editor_content_filter::ContentFilterView>,
    pub editor_path_rules: Option<pages::editor_path_rules::PathRulesState>,
    /// In-progress path-rule form snapshots keyed by `(site, kind)`,
    /// restored when the editor is re-initialized (Python pending
    /// snapshot flow).
    pub editor_path_snapshots: std::collections::BTreeMap<(String, String), serde_json::Value>,
    pub editor_postprocessor: Option<pages::editor_postprocessor::PostprocessorState>,
    /// Stage-2 composer state (generated-form/reference pendings, path
    /// overrides, OAuth process; see `pages::composer::Stage2State`).
    pub composer_stage2: pages::composer::Stage2State,
    /// Last OAuth-site index mirrored into the auth-site combo, so a change
    /// originating from the auth combo is not overridden on the next refresh.
    pub composer_last_oauth_index: Option<i32>,
    /// Cached cookies.txt validation keyed by path plus file stamp, so typing
    /// in the composer does not re-read the file on every keystroke.
    pub composer_cookies_check: Option<((String, String), Option<String>)>,
    schedule_poll: Option<mpsc::Receiver<SchedulePollResult>>,
    manage_db: Option<mpsc::Receiver<ManageDbResult>>,
    closing_requested: bool,
    pub last_schedule_poll: Instant,
    pub last_clipboard_poll: Instant,
    last_session_autosave: Instant,
    account_context: Arc<Mutex<AccountConfigContext>>,
}

impl App {
    fn new() -> Self {
        let app_dir = app_dir_path();
        let (startup_sender, startup_receiver) = mpsc::channel();
        let startup_dir = app_dir.clone();
        let database_startup = std::thread::Builder::new()
            .name("gdlscrape-database-startup".to_owned())
            .spawn(move || {
                let _ = startup_sender.send(DatabaseStartup::open(&startup_dir));
            })
            .inspect_err(|error| eprintln!("feature store startup unavailable: {error}"))
            .ok()
            .map(|_| startup_receiver);
        let messages = Arc::new(Mutex::new(Vec::new()));
        let confirm_state = Arc::new(Mutex::new(ConfirmState::new()));
        let account_context = Arc::new(Mutex::new(AccountConfigContext {
            runtime_dir: gdl_manage::secure_runtime_dir_in(&app_dir),
            store_initializing: database_startup.is_some(),
            ..AccountConfigContext::default()
        }));
        let secret_vault = Arc::new(gdl_store::SecretVault::new(
            gdl_core::app_data_dir()
                .unwrap_or_else(|_| std::path::PathBuf::from("."))
                .join(gdl_store::VAULT_FILE),
        ));
        let persistence_slot = Arc::new(Mutex::new(None));
        let services = GuiServices {
            messages: Arc::clone(&messages),
            persistence: Arc::clone(&persistence_slot),
            confirm: Arc::clone(&confirm_state),
            account_context: Arc::clone(&account_context),
            secret_vault: Arc::clone(&secret_vault),
        };
        let mut controller = QueueController::with_parts(
            Box::new(gdl_worker::DownloadWorkerFactory::new()),
            Box::new(services),
        );
        // External executable discovery is performed by the startup worker;
        // probing Python can block for several seconds.
        controller.config_path = gdl_core::detect_config_path();
        {
            let mut context = lock(&account_context);
            context.config_path = controller.config_path.clone();
        }
        controller.output_dir = "./downloads".to_owned();
        // Python starts Dark (`window.py`: `current_theme = "dark"`,
        // `application.py` installs the dark palette first; a saved theme
        // from the autosave then overrides it).  The queue controller's
        // own default is Light, so seed it here: an autosave written
        // before the first settings sync would otherwise persist
        // `theme: false` and reopen Light on the next launch.
        controller.dark_theme_enabled = true;
        // The queue crate's minimal autosave contains a raw executable path;
        // the GUI writes the full, redacted session payload on its timer.
        controller.autosave_path = None;
        // Replay the Python `AppWindow.__init__` order: env probe, then counts.
        let _ = controller.refresh_env();
        let _ = controller.update_counts();
        Self {
            controller,
            messages,
            store: None,
            persistence: None,
            persistence_slot,
            database_startup,
            recovery_pending: Vec::new(),
            history_requests: pages::history::HistoryRequests::default(),
            app_dir,
            confirm_state,
            pending_resume: None,
            pending_output_by_tag: None,
            clipboard_inbox: gdl_manage::ClipboardInbox::new(),
            visible_map: Vec::new(),
            selection_anchor: None,
            models_dirty: true,
            link_builder: pages::link_builder::LinkBuilderState::default(),
            manage: pages::manage::ManageState::new(),
            secret_vault,
            active_account_profile_id: None,
            composer_existing_config: serde_json::json!({}),
            composer_config_error: None,
            composer_loaded_state: None,
            composer_selected_sites: std::collections::BTreeSet::new(),
            composer_auth_category: String::new(),
            composer_auth_method: String::new(),
            composer_studio_config: serde_json::json!({}),
            composer_studio_removals: Vec::new(),
            composer_studio_site: String::new(),
            editor_config_value: None,
            editor_config_value_target: None,
            editor_content_filter: None,
            editor_path_rules: None,
            editor_path_snapshots: std::collections::BTreeMap::new(),
            editor_postprocessor: None,
            composer_stage2: pages::composer::Stage2State::default(),
            composer_last_oauth_index: None,
            composer_cookies_check: None,
            schedule_poll: None,
            manage_db: None,
            closing_requested: false,
            last_schedule_poll: Instant::now(),
            last_clipboard_poll: Instant::now(),
            last_session_autosave: Instant::now(),
            account_context,
        }
    }

    pub(crate) fn sync_account_context(&self) {
        let mut context = lock(&self.account_context);
        context.config_path = self.controller.config_path.clone();
        context.active_account_profile_id = self.active_account_profile_id;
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
// UI refresh (controller state -> Slint properties), poll, confirm popup
// ---------------------------------------------------------------------------

pub(crate) fn refresh(window: &AppWindow, app: &mut App, rebuild_models: bool) {
    let controller = &mut app.controller;
    let counts = controller.update_counts();
    let running = controller.is_busy();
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
        if indonesian {
            format!("{total} TAUTAN")
        } else {
            format!("{total} {}", if total == 1 { "LINK" } else { "LINKS" })
        }
        .into(),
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
    window.set_eta_text(pages::dashboard::eta_display(&eta, indonesian).into());
    window.set_metric_eta_text(pages::dashboard::eta_metric(&eta, indonesian).into());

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
    window.set_activity_level(pages::dashboard::activity_level(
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

    if rebuild_models || app.models_dirty {
        pages::transfers::build_queue_model(window, app);
        pages::workers::build_worker_model(window, app);
        app.models_dirty = false;
    }
}

/// Poll the controller (debounce, delayed start, worker events) — the
/// Slint equivalent of the Python QTimer/ETA timers. The GUI thread
/// owns controller updates and the scheduler dispatch.
fn begin_close(app: &mut App) {
    if app.closing_requested {
        return;
    }
    app.closing_requested = true;
    app.controller.delayed_start_at = None;
    app.controller.stop_download();
    pages::composer::stop_oauth_process(app);
    app.controller
        .append_log("[app] closing after worker and database cleanup");
}

fn ready_to_close(app: &App) -> bool {
    app.closing_requested
        && !app.controller.is_busy()
        && app.schedule_poll.is_none()
        && app.manage_db.is_none()
        && !app.history_requests.is_clearing()
        && app
            .persistence
            .as_ref()
            .is_none_or(|worker| !worker.is_busy())
}

struct DatabaseStartup {
    store: Arc<FeatureStore>,
    worker: PersistenceWorker,
    notice: Option<gdl_manage::state::RecoveredDatabaseNotice>,
    history: Result<Vec<serde_json::Value>, String>,
    interrupted: Result<Vec<serde_json::Value>, String>,
    gallery_dl: Option<String>,
}

impl DatabaseStartup {
    fn open(app_dir: &Path) -> Result<Self, String> {
        let store = Arc::new(
            FeatureStore::new(app_dir.join(gdl_store::FEATURE_DB))
                .map_err(|error| error.to_string())?,
        );
        if let Err(error) = migrate_legacy_history(&store, &app_dir.join("job_history.jsonl")) {
            eprintln!("legacy history migration failed: {error}");
        }
        let notice = gdl_manage::start_management_services(
            &store,
            &gdl_manage::secure_runtime_dir_in(app_dir),
        );
        let history = store
            .list_history(500, "")
            .map_err(|error| error.to_string());
        let interrupted = store.interrupted_runs().map_err(|error| error.to_string());
        let gallery_dl = if interrupted.as_ref().is_ok_and(|rows| !rows.is_empty()) {
            gdl_core::find_gallery_dl_external()
        } else {
            None
        };
        let worker =
            PersistenceWorker::new(Arc::clone(&store)).map_err(|error| error.to_string())?;
        Ok(Self {
            store,
            worker,
            notice,
            history,
            interrupted,
            gallery_dl,
        })
    }
}

fn submit_recovery_resolution(
    worker: &PersistenceWorker,
    messages: Arc<Mutex<Vec<(String, String, String)>>>,
    ids: Vec<i64>,
) -> Result<(), String> {
    worker.submit(move |store| {
        if let Err(error) = store.resolve_interrupted_runs(&ids) {
            lock(&messages).push((
                "Recovery database".into(),
                gdl_core::redact_sensitive_text(&error.to_string()),
                "error".into(),
            ));
        }
    })
}

struct StartupRecovery {
    interrupted: Result<Vec<serde_json::Value>, String>,
    worker: PersistenceWorker,
    messages: Arc<Mutex<Vec<(String, String, String)>>>,
}

impl gdl_manage::RecoveryStore for StartupRecovery {
    fn interrupted_runs(&self) -> Result<Vec<serde_json::Value>, String> {
        self.interrupted.clone()
    }

    fn resolve_interrupted_runs(&self, ids: &[i64]) -> Result<(), String> {
        submit_recovery_resolution(&self.worker, Arc::clone(&self.messages), ids.to_vec())
    }
}

fn poll_database_startup(window: &AppWindow, app: &mut App) {
    let Some(receiver) = app.database_startup.take() else {
        return;
    };
    let result = match receiver.try_recv() {
        Ok(result) => result,
        Err(mpsc::TryRecvError::Empty) => {
            app.database_startup = Some(receiver);
            return;
        }
        Err(mpsc::TryRecvError::Disconnected) => {
            Err("Database initialization stopped unexpectedly.".into())
        }
    };
    lock(&app.account_context).store_initializing = false;
    let startup = match result {
        Ok(startup) => startup,
        Err(error) => {
            app.controller
                .append_log(&format!("[database] opening feature store failed: {error}"));
            return;
        }
    };
    *lock(&app.persistence_slot) = Some(startup.worker.clone());
    app.persistence = Some(startup.worker.clone());
    app.store = Some(startup.store);
    if app.closing_requested {
        return;
    }
    if let Some(notice) = startup.notice {
        app.controller.append_log(&notice.log_line);
        window.set_message_title(notice.title.into());
        window.set_message_text(notice.message.into());
        window.set_show_message(true);
    }
    match startup.history {
        Ok(history) => pages::history::show_history_records(window, &history),
        Err(error) => app
            .controller
            .append_log(&format!("[history] startup refresh failed: {error}")),
    }
    if app.controller.gdl_cmd.is_empty()
        && window.get_gdl_cmd_text().is_empty()
        && let Some(command) = startup.gallery_dl
    {
        window.set_gdl_cmd_text(command.as_str().into());
        app.controller.gdl_cmd = command;
    }
    let store = StartupRecovery {
        interrupted: startup.interrupted,
        worker: startup.worker,
        messages: Arc::clone(&app.messages),
    };
    let mut ui = GuiRecoveryUi { window, app };
    if let Err(error) = gdl_manage::offer_crash_recovery(&store, &mut ui, 0, false) {
        ui.app.controller.append_log(&format!("[recovery] {error}"));
    }
    if window.get_show_manage() {
        submit_manage_db(window, ui.app, "manage");
    }
}

pub(crate) fn poll(window: &AppWindow, app_arc: &Arc<Mutex<App>>) {
    let mut autosave_due = false;
    let close;
    {
        let Ok(mut app) = app_arc.lock() else {
            return;
        };
        poll_database_startup(window, &mut app);
        let debounced = app.controller.poll_debounce();
        lock(&app.confirm_state).context = Some(DELAYED_START_RESUME_ACTION.to_owned());
        // The delayed start can fire long after the last manual action.
        app.sync_account_context();
        let delayed = app.controller.poll_delayed_start();
        lock(&app.confirm_state).context = None;
        let had_scheduled_queue = app.controller.scheduled_queue_restore.is_some();
        let prepared = app.controller.poll_pending_start();
        if let Some(started) = prepared {
            let ids = std::mem::take(&mut app.recovery_pending);
            if started
                && !ids.is_empty()
                && let Some(worker) = app.persistence.as_ref()
            {
                let _ = submit_recovery_resolution(worker, Arc::clone(&app.messages), ids);
            }
        }
        let (_, worker_models_changed) = app.controller.drain_worker_events_up_to(256);
        if had_scheduled_queue && app.controller.scheduled_queue_restore.is_none() {
            window.set_commands_text(app.controller.editor_text.as_str().into());
        }
        poll_manage_db(window, &mut app);
        poll_schedule(window, &mut app);
        if app.last_session_autosave.elapsed() >= SESSION_AUTOSAVE_INTERVAL {
            app.last_session_autosave = Instant::now();
            autosave_due = true;
        }
        let rebuild =
            debounced.is_some() || delayed.is_some() || prepared.is_some() || worker_models_changed;
        if window.get_show_manage()
            && !app.controller.is_busy()
            && app.clipboard_inbox.enabled
            && app.last_clipboard_poll.elapsed() >= CLIPBOARD_POLL_INTERVAL
        {
            app.last_clipboard_poll = Instant::now();
            if let Ok(text) = pages::composer::read_clipboard_text() {
                match app.clipboard_inbox.poll(&text, &window.get_commands_text()) {
                    gdl_manage::ClipboardInboxOutcome::Added { combined, count } => {
                        app.controller.editor_text = combined.clone();
                        window.set_commands_text(combined.into());
                        // Parse the added rows now: the inbox already validated
                        // them, and the queue table must not stay stale.
                        let _ = app.controller.rebuild_from_text();
                        app.controller
                            .append_log(&gdl_manage::ClipboardInbox::added_log(count));
                        app.models_dirty = true;
                    }
                    gdl_manage::ClipboardInboxOutcome::QueueUnparsable(error) => app
                        .controller
                        .append_log(&gdl_manage::ClipboardInbox::unparsable_queue_log(&error)),
                    gdl_manage::ClipboardInboxOutcome::AdditionsRejected(error) => app
                        .controller
                        .append_log(&gdl_manage::ClipboardInbox::rejected_additions_log(&error)),
                    gdl_manage::ClipboardInboxOutcome::Ignored => {}
                }
            }
        }
        refresh(window, &mut app, rebuild);
        // Worker events and delayed/scheduled starts queue service messages
        // during the poll itself; surface them now instead of leaving them
        // stale until the next click.
        show_first_message(window, &mut app);
        close = ready_to_close(&app);
    }
    if close {
        pages::run::autosave_full_session_sync(window, app_arc);
        let _ = window.hide();
        return;
    }
    if autosave_due {
        pages::run::autosave_full_session(window, app_arc);
    }
    // A confirmation raised inside the delayed-start path resumes by
    // starting now, not by re-running a UI action.
    present_pending_confirm(window, app_arc, DELAYED_START_RESUME_ACTION);
}

/// Show a drained service message in the scroll-message dialog (if any).
pub(crate) fn show_first_message(window: &AppWindow, app: &mut App) {
    if let Some((title, detail, _level)) = app.drain_messages() {
        window.set_message_title(title.into());
        window.set_message_text(detail.into());
        window.set_show_message(true);
    }
}

/// Apply a UI-language change everywhere the language is mirrored: the
/// window flag, help text, controller setting, and filter labels. Shared by
/// the live language combo and session restore.
pub(crate) fn apply_language(window: &AppWindow, app: &mut App, indonesian: bool) {
    window.set_indonesian(indonesian);
    window.set_help_text(
        gdl_reports::database_help_text(Some(if indonesian { "Indonesia" } else { "English" }))
            .into(),
    );
    app.controller.help_language = if indonesian {
        "Indonesia".to_owned()
    } else {
        "English".to_owned()
    };
    let queue_filter = window.get_queue_filter_value().to_string();
    window.set_queue_filter_value(
        pages::transfers::localized_queue_filter(&queue_filter, indonesian).into(),
    );
    pages::log::sync_log_filter_items(window, app);
    let _ = app.controller.update_counts();
}

/// If a controller `confirm()` queued a request during the action that
/// just ran, show the modal popup now and remember which action to resume
/// on Confirm.  While a popup is already up the request stays queued.
pub(crate) fn present_pending_confirm(
    window: &AppWindow,
    app_arc: &Arc<Mutex<App>>,
    resume_action: &str,
) {
    let pending = {
        let Ok(app) = app_arc.lock() else {
            return;
        };
        let mut state = lock(&app.confirm_state);
        if window.get_show_confirm() {
            None
        } else {
            state.take_pending()
        }
    };
    let Some(pending) = pending else {
        return;
    };
    if let Ok(mut app) = app_arc.lock() {
        // The request carries the context stamped when it was queued; the
        // caller argument is only a fallback for requests queued outside an
        // action (recovery at startup).  Never overwrite the queued item's
        // own resume action from here.
        app.pending_resume = pending
            .resume_action
            .clone()
            .or_else(|| (!resume_action.is_empty()).then(|| resume_action.to_owned()));
    }
    window.set_confirm_title(pending.title.into());
    window.set_confirm_prompt(pending.prompt.into());
    window.set_show_confirm(true);
}

/// Popup Confirm button: arm the one-shot approval and re-run the pending
/// action (which consumes the approval in its `confirm()` call).
pub(crate) fn handle_confirm_approved(window: &AppWindow, app_arc: &Arc<Mutex<App>>) {
    let resume = {
        let Ok(mut app) = app_arc.lock() else {
            return;
        };
        let resume = app.pending_resume.take();
        lock(&app.confirm_state).approve();
        resume
    };
    window.set_show_confirm(false);
    match resume.as_deref() {
        Some(DELAYED_START_RESUME_ACTION) => {
            if let Ok(mut app) = app_arc.lock() {
                let _ = app.controller.start_download_now();
                show_first_message(window, &mut app);
                let dirty = app.models_dirty;
                refresh(window, &mut app, dirty);
            }
            if let Ok(app) = app_arc.lock() {
                lock(&app.confirm_state).disarm();
            }
            present_pending_confirm(window, app_arc, DELAYED_START_RESUME_ACTION);
        }
        Some(action) => handle_action(window, app_arc, action),
        None => {}
    }
}

/// Popup Cancel button: drop the request/resume and do nothing else —
/// the gated action does not run (Python `res != Yes: return`).
pub(crate) fn handle_confirm_cancelled(window: &AppWindow, app_arc: &Arc<Mutex<App>>) {
    if let Ok(mut app) = app_arc.lock() {
        app.pending_resume = None;
        app.pending_output_by_tag = None;
        lock(&app.confirm_state).cancel();
    }
    window.set_show_confirm(false);
    // No fallback resume token: a queued request carries its own stamped
    // action, and guessing here could start the wrong action.
    present_pending_confirm(window, app_arc, "");
}

// ---------------------------------------------------------------------------
// Thread helpers: blocking work off the GUI thread, results posted back
// ---------------------------------------------------------------------------

pub(crate) fn spawn_and_post<T, F, D>(
    window: &AppWindow,
    app_arc: &Arc<Mutex<App>>,
    work: F,
    done: D,
) where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
    D: FnOnce(&AppWindow, &mut App, T) + Send + 'static,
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

pub(crate) fn exports_dir(app_dir: &Path) -> PathBuf {
    let dir = app_dir.join("exports");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Collected report messages plus the (log, message) callback pair the
/// `gdl_reports` writers expect.
pub(crate) type ReportSinks = (
    Arc<Mutex<Vec<gdl_reports::ReportMessage>>>,
    Box<dyn FnMut(&str)>,
    Box<dyn FnMut(&gdl_reports::ReportMessage)>,
);

/// Collect `ReportMessage`s produced on a worker thread into plain strings.
pub(crate) fn collect_messages() -> ReportSinks {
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

pub(crate) fn show_report_messages(
    window: &AppWindow,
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

/// Apply a user-chosen theme (header combo / Feature Hub toggle), mirror
/// it into the controller, and persist it right away — Python's
/// `set_theme(..., persist=True)` autosaves on every change, so the choice
/// survives even if the app never closes cleanly.
pub(crate) fn apply_theme_choice(window: &AppWindow, app_arc: &Arc<Mutex<App>>, dark: bool) {
    window.global::<Theme>().set_dark(dark);
    if let Ok(mut app) = app_arc.lock() {
        app.controller.dark_theme_enabled = dark;
    }
    pages::run::autosave_full_session(window, app_arc);
}

pub(crate) fn sync_settings_from_window(window: &AppWindow, app: &mut App) {
    let controller = &mut app.controller;
    controller.dark_theme_enabled = window.global::<Theme>().get_dark();
    controller.compact_mode = window.get_compact_mode();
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
    app.sync_account_context();
}

// ---------------------------------------------------------------------------
// Action handling (every button funnels through here, then its page module)
// ---------------------------------------------------------------------------

/// Wrapper: run the action, then surface any confirmation it raised as a
/// modal popup (see `present_pending_confirm`).
fn link_site_key_from_value(value: &str) -> String {
    if value == "Detect website from URL" || value == "Kenali situs dari tautan" {
        String::new()
    } else {
        value.trim().to_lowercase()
    }
}

fn link_mode_key_from_value(site: &str, value: &str, indonesian: bool) -> String {
    for (key, label) in pages::link_builder::mode_options(site, indonesian) {
        if label == value {
            return key;
        }
    }
    // fallback: try other language
    for (key, label) in pages::link_builder::mode_options(site, !indonesian) {
        if label == value {
            return key;
        }
    }
    "url".to_owned()
}

fn push_link_builder(window: &AppWindow, app: &mut App) {
    let indonesian = window.get_indonesian();
    pages::link_builder::sync_state(&mut app.link_builder, indonesian);
    let sites = pages::link_builder::site_options(indonesian);
    let site_labels: Vec<slint::SharedString> =
        sites.iter().map(|(_, l)| l.clone().into()).collect();
    let selected_site_label = sites
        .iter()
        .find(|(k, _)| k == &app.link_builder.site_key)
        .map(|(_, l)| l.clone())
        .unwrap_or_else(|| {
            pages::link_builder::site_options(indonesian)
                .first()
                .map(|(_, label)| label.clone())
                .unwrap_or_default()
        });
    let modes = pages::link_builder::mode_options(&app.link_builder.site_key, indonesian);
    let mode_labels: Vec<slint::SharedString> =
        modes.iter().map(|(_, l)| l.clone().into()).collect();
    let selected_mode_label = modes
        .iter()
        .find(|(k, _)| k == &app.link_builder.mode_key)
        .map(|(_, l)| l.clone())
        .unwrap_or_else(|| modes.first().map(|(_, l)| l.clone()).unwrap_or_default());
    let specs = pages::link_builder::field_specs(
        &app.link_builder.site_key,
        &app.link_builder.mode_key,
        indonesian,
    );
    let get = |idx: usize| specs.get(idx).cloned().unwrap_or_default();
    let f1 = get(0);
    let f2 = get(1);
    let f3 = get(2);
    window.set_link_site_model(slint::ModelRc::new(slint::VecModel::from(site_labels)));
    window.set_link_site_value(selected_site_label.into());
    window.set_link_mode_model(slint::ModelRc::new(slint::VecModel::from(mode_labels)));
    window.set_link_mode_value(selected_mode_label.into());
    window.set_link_field1_label(f1.0.clone().into());
    window.set_link_field1_placeholder(f1.1.clone().into());
    window.set_link_field2_label(f2.0.clone().into());
    window.set_link_field2_placeholder(f2.1.clone().into());
    window.set_link_field3_label(f3.0.clone().into());
    window.set_link_field3_placeholder(f3.1.clone().into());
    window.set_link_field2_visible(specs.len() > 1);
    window.set_link_field3_visible(specs.len() > 2);
    window.set_link_field1_text(app.link_builder.fields[0].clone().into());
    window.set_link_field2_text(app.link_builder.fields[1].clone().into());
    window.set_link_field3_text(app.link_builder.fields[2].clone().into());
    window.set_link_batch_mode(app.link_builder.batch);
    window.set_link_batch_text(app.link_builder.batch_text.clone().into());
    window.set_link_preview_text(app.link_builder.preview.clone().into());
    window.set_link_note_text(app.link_builder.note.clone().into());
    window.set_link_help_text(
        pages::link_builder::help_text(
            &app.link_builder.site_key,
            &app.link_builder.mode_key,
            indonesian,
        )
        .into(),
    );
    window.set_link_detected_site_text(app.link_builder.detected_site.clone().into());
    let has_links = !app.link_builder.preview.trim().is_empty()
        && !app.link_builder.note.contains("Fill")
        && !app.link_builder.note.contains("Isi kolom")
        && !app.link_builder.note.contains("Line ")
        && !app.link_builder.note.contains("Baris ");
    window.set_link_can_add(has_links);
    window.set_link_can_copy(has_links);
    window.set_link_can_export(has_links);
    window.set_link_can_configure(!app.link_builder.detected_site.is_empty() && has_links);
}

fn pull_link_builder(window: &AppWindow, app: &mut App) {
    let indonesian = window.get_indonesian();
    let site_value = window.get_link_site_value().to_string();
    let mode_value = window.get_link_mode_value().to_string();
    let site_key = link_site_key_from_value(&site_value);
    let mode_key = link_mode_key_from_value(&site_key, &mode_value, indonesian);
    // Pull what the window shows while the OLD key is still active and save
    // it under that key; storing after the switch wrote the old site's
    // fields into the new site's draft.
    app.link_builder.fields = [
        window.get_link_field1_text().to_string(),
        window.get_link_field2_text().to_string(),
        window.get_link_field3_text().to_string(),
    ];
    app.link_builder.batch = window.get_link_batch_mode();
    app.link_builder.batch_text = window.get_link_batch_text().to_string();
    pages::link_builder::store_draft(&mut app.link_builder);
    app.link_builder.site_key = site_key;
    app.link_builder.mode_key = mode_key;
}

fn push_manage(window: &AppWindow, app: &mut App) {
    let active_id = app.active_account_profile_id;
    window.set_manage_active_tab(app.manage.active_tab);
    let account_rows = pages::manage::account_rows(&app.manage, active_id);
    window.set_manage_account_rows(slint::ModelRc::new(slint::VecModel::from(account_rows)));
    window.set_manage_selected_account(app.manage.selected_account);
    window.set_manage_account_name(app.manage.account_form.name.clone().into());
    // The site combo shows the friendly preset label (`Pixiv (pixiv)`)
    // of the form's category, like Python's editable combo after
    // `clear_form()` selects the pixiv preset.
    window.set_manage_account_site(
        pages::manage::account_site_label(&app.manage.account_form.site).into(),
    );
    let sites: Vec<slint::SharedString> = pages::manage::account_site_model()
        .into_iter()
        .map(Into::into)
        .collect();
    window.set_manage_account_site_model(slint::ModelRc::new(slint::VecModel::from(sites)));
    window.set_manage_account_auth(
        pages::manage::auth_kind_to_label(&app.manage.account_form.auth_kind).into(),
    );
    window.set_manage_account_username(app.manage.account_form.username.clone().into());
    window.set_manage_account_password(app.manage.account_form.password.clone().into());
    window.set_manage_account_browser(app.manage.account_form.browser.clone().into());
    window
        .set_manage_account_browser_profile(app.manage.account_form.browser_profile.clone().into());
    window.set_manage_account_browser_domain(app.manage.account_form.browser_domain.clone().into());
    window.set_manage_account_cookie_file(app.manage.account_form.cookie_file.clone().into());
    window.set_manage_account_secret_key(app.manage.account_form.secret_key.clone().into());
    window.set_manage_account_oauth_instance(app.manage.account_form.oauth_instance.clone().into());
    window.set_manage_account_cache_path(app.manage.account_form.cache_file.clone().into());
    window.set_manage_account_status(app.manage.account_status.clone().into());

    let sched_rows = pages::manage::schedule_rows(&app.manage);
    window.set_manage_schedule_rows(slint::ModelRc::new(slint::VecModel::from(sched_rows)));
    window.set_manage_selected_schedule(app.manage.selected_schedule);
    window.set_manage_schedule_name(app.manage.schedule_name.clone().into());
    window.set_manage_schedule_command(app.manage.schedule_command.clone().into());
    window.set_manage_schedule_mode(app.manage.schedule_mode.clone().into());
    window.set_manage_schedule_interval(app.manage.schedule_interval);
    window.set_manage_schedule_daily(app.manage.schedule_daily.clone().into());
    window.set_manage_schedule_weekly(app.manage.schedule_weekly.clone().into());
    window.set_manage_schedule_weekly_time(app.manage.schedule_weekly_time.clone().into());
    window.set_manage_schedule_enabled(app.manage.schedule_enabled);
    window.set_manage_schedule_status(app.manage.schedule_status.clone().into());
    let schedule_accounts: Vec<slint::SharedString> =
        pages::manage::schedule_account_model(&app.manage)
            .into_iter()
            .map(Into::into)
            .collect();
    window.set_manage_schedule_account_model(slint::ModelRc::new(slint::VecModel::from(
        schedule_accounts,
    )));
    window.set_manage_schedule_account(
        pages::manage::schedule_account_label(&app.manage, app.manage.schedule_account_profile_id)
            .into(),
    );

    let lib_rows = pages::manage::library_rows(&app.manage);
    window.set_manage_library_rows(slint::ModelRc::new(slint::VecModel::from(lib_rows)));
    window.set_manage_selected_library(app.manage.selected_library);
    window.set_manage_library_search(app.manage.library_search.clone().into());
    window.set_manage_library_status(app.manage.library_status.clone().into());

    let hist_rows: Vec<slint::SharedString> = pages::manage::history_rows(&app.manage)
        .into_iter()
        .map(Into::into)
        .collect();
    window.set_manage_history_rows(slint::ModelRc::new(slint::VecModel::from(hist_rows)));
    window.set_manage_history_status(app.manage.history_status.clone().into());
    window.set_manage_inbox_enabled(app.clipboard_inbox.enabled);
    window.set_manage_inbox_allowed_hosts(app.clipboard_inbox.allowed_hosts.clone().into());

    // Application tab summary labels (application_tools.py wording).
    let path_var = std::env::var("PATH").unwrap_or_default();
    let ffmpeg = pages::manage::find_on_path("ffmpeg", &path_var);
    let indonesian = window.get_indonesian();
    window.set_manage_app_status_text(
        pages::manage::application_status_text(
            env!("CARGO_PKG_VERSION"),
            app.manage.module_version.as_deref().unwrap_or(""),
            pages::manage::command_available(&app.controller.gdl_cmd, &path_var),
            ffmpeg.is_some(),
            indonesian,
        )
        .into(),
    );
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let output_resolved = pages::manage::resolve_lexical_path(&app.controller.output_dir, &cwd);
    let (config_display, config_exists) = match app.controller.config_path.as_deref() {
        Some(path) if !path.trim().is_empty() => (
            Some(pages::manage::resolve_lexical_path(path, &cwd)),
            gdl_core::safe_expand_path(path).exists(),
        ),
        _ => (None, false),
    };
    let app_dir_text = app.app_dir.display().to_string();
    window.set_manage_app_locations_text(
        pages::manage::application_locations_text(
            Some(&app.controller.gdl_cmd),
            config_display.as_deref(),
            config_exists,
            &output_resolved,
            &app_dir_text,
            ffmpeg.as_deref(),
            indonesian,
        )
        .into(),
    );
}

fn pull_manage_account_form(window: &AppWindow, app: &mut App) {
    pages::manage::pull_account_form(
        &mut app.manage,
        &pages::manage::AccountFormValues {
            name: window.get_manage_account_name().as_ref(),
            site: window.get_manage_account_site().as_ref(),
            auth: window.get_manage_account_auth().as_ref(),
            username: window.get_manage_account_username().as_ref(),
            password: window.get_manage_account_password().as_ref(),
            browser: window.get_manage_account_browser().as_ref(),
            browser_profile: window.get_manage_account_browser_profile().as_ref(),
            browser_domain: window.get_manage_account_browser_domain().as_ref(),
            cookie_file: window.get_manage_account_cookie_file().as_ref(),
            secret_key: window.get_manage_account_secret_key().as_ref(),
            oauth_instance: window.get_manage_account_oauth_instance().as_ref(),
            cache_path: window.get_manage_account_cache_path().as_ref(),
        },
    );
}

fn pull_manage_schedule_form(window: &AppWindow, app: &mut App) {
    app.manage.schedule_name = window.get_manage_schedule_name().to_string();
    app.manage.schedule_command = window.get_manage_schedule_command().to_string();
    app.manage.schedule_mode = window.get_manage_schedule_mode().to_string();
    app.manage.schedule_interval = window.get_manage_schedule_interval();
    app.manage.schedule_daily = window.get_manage_schedule_daily().to_string();
    app.manage.schedule_weekly = window.get_manage_schedule_weekly().to_string();
    app.manage.schedule_weekly_time = window.get_manage_schedule_weekly_time().to_string();
    app.manage.schedule_enabled = window.get_manage_schedule_enabled();
    let schedule_account = window.get_manage_schedule_account().to_string();
    let schedule_account_id =
        pages::manage::schedule_account_id_from_label(&app.manage, &schedule_account);
    app.manage.schedule_account = schedule_account;
    app.manage.schedule_account_profile_id = schedule_account_id;
    app.manage.library_search = window.get_manage_library_search().to_string();
    app.manage.active_tab = window.get_manage_active_tab();
}

fn run_manage_cache_action(
    window: &AppWindow,
    app_arc: &Arc<Mutex<App>>,
    app: &mut App,
    action: &str,
    confirm: &mut dyn FnMut(&str, &str) -> bool,
) {
    use gdl_manage::accounts::{AccountActionOutcome, prepare_account_action};

    let Some(record) = usize::try_from(app.manage.selected_account)
        .ok()
        .and_then(|index| app.manage.accounts.get(index))
    else {
        app.manage.account_status = "Select a saved account profile first.".to_owned();
        return;
    };
    match prepare_account_action(
        &app.controller.gdl_cmd,
        app.controller.config_path.as_deref(),
        record,
        action,
        confirm,
    ) {
        AccountActionOutcome::Ready(prepared) => {
            app.manage.account_status = prepared.initial_output.trim().to_owned();
            let command = prepared
                .argv
                .iter()
                .map(|argument| gdl_core::quote_arg_for_preview(argument))
                .collect::<Vec<_>>()
                .join(" ");
            spawn_and_post(
                window,
                app_arc,
                move || {
                    gdl_worker::CommandProbeWorker::new(
                        command,
                        Vec::new(),
                        Duration::from_secs(60),
                    )
                    .run()
                },
                move |window, app, result| {
                    let output = if !result.error.is_empty() {
                        result.error
                    } else if !result.output.trim().is_empty() {
                        result.output.trim().to_owned()
                    } else if result.return_code == 0 {
                        "Completed.".to_owned()
                    } else {
                        format!("gallery-dl exited with status {}.", result.return_code)
                    };
                    app.manage.account_status = format!("{}: {output}", prepared.label);
                    push_manage(window, app);
                },
            );
        }
        AccountActionOutcome::Warning(message) => {
            app.manage.account_status = format!("{}: {}", message.title, message.message);
        }
        AccountActionOutcome::Cancelled => {
            app.manage.account_status = "Cancelled.".to_owned();
        }
    }
}

struct ManageDbResult {
    action: String,
    state: pages::manage::ManageState,
    active: Option<Option<i64>>,
    confirmation: Option<PendingConfirm>,
}

fn submit_manage_db(window: &AppWindow, app: &mut App, action: &str) {
    if app.manage_db.is_some() || app.closing_requested {
        return;
    }
    let Some(worker) = app.persistence.clone() else {
        app.controller
            .append_log("[manage] feature store unavailable");
        return;
    };
    let jobs = if action == "manage-library-add-queue" {
        if !app
            .controller
            .replace_editor_text(window.get_commands_text().to_string())
        {
            show_first_message(window, app);
            return;
        }
        app.models_dirty = true;
        app.controller.jobs.clone()
    } else {
        Vec::new()
    };
    let mut state = app.manage.clone();
    let active = app.active_account_profile_id;
    let vault = Arc::clone(&app.secret_vault);
    let action = action.to_owned();
    let search = action == "manage-library-search";
    let mut approved = std::mem::take(&mut lock(&app.confirm_state).approved);
    match worker.request(move |store| {
        let mut confirmation = None;
        let mut confirm = |title: &str, prompt: &str| {
            if std::mem::take(&mut approved) {
                return true;
            }
            confirmation = Some(PendingConfirm {
                title: title.to_owned(),
                prompt: prompt.to_owned(),
                resume_action: Some(action.clone()),
            });
            false
        };
        let mut account_change = None;
        use pages::manage;
        match action.as_str() {
            "manage" => {
                manage::refresh_accounts(&mut state, store);
                manage::refresh_schedules(&mut state, store);
                manage::refresh_library(&mut state, store);
                manage::refresh_history(&mut state, store);
            }
            "manage-account-save" => manage::save_account(&mut state, store, &vault, &mut confirm),
            "manage-account-use" => {
                account_change = manage::activate_account(&mut state, store, &vault).map(Some)
            }
            "manage-account-forget-secret" => {
                manage::forget_account_secret(&mut state, store, &vault, &mut confirm)
            }
            "manage-account-delete" => {
                let mut next = active;
                manage::delete_account(&mut state, store, &vault, &mut next, &mut confirm);
                if next != active {
                    account_change = Some(next);
                }
            }
            "manage-tab-4" => manage::refresh_accounts(&mut state, store),
            "manage-tab-2" => manage::refresh_schedules(&mut state, store),
            "manage-schedule-save" => manage::save_schedule(&mut state, store, &mut confirm),
            "manage-schedule-toggle" => manage::toggle_schedule(&mut state, store),
            "manage-schedule-delete" => manage::delete_schedule(&mut state, store),
            "manage-schedule-advance" => manage::advance_schedule(&mut state, store),
            "manage-schedule-defer" => manage::defer_schedule(&mut state, store),
            "manage-tab-1" | "manage-library-refresh" | "manage-library-search" => {
                manage::refresh_library(&mut state, store)
            }
            "manage-library-add-queue" => {
                manage::add_library_from_queue(&mut state, store, &jobs, active)
            }
            "manage-library-delete" => manage::delete_selected_library(&mut state, store),
            "manage-history-refresh" => manage::refresh_history(&mut state, store),
            _ => {}
        }
        ManageDbResult {
            action,
            state,
            active: account_change,
            confirmation,
        }
    }) {
        Ok(receiver) => {
            app.manage_db = Some(receiver);
            window.set_manage_db_busy(!search);
        }
        Err(error) => app.controller.append_log(&format!("[manage] {error}")),
    }
}

fn poll_manage_db(window: &AppWindow, app: &mut App) {
    let Some(receiver) = app.manage_db.take() else {
        return;
    };
    match receiver.try_recv() {
        Ok(result) => {
            window.set_manage_db_busy(false);
            if let Some(confirmation) = result.confirmation {
                if window.get_show_manage() && !app.closing_requested {
                    lock(&app.confirm_state).pending.push_back(confirmation);
                }
                return;
            }
            if result.action == "manage-library-search" {
                let latest = window.get_manage_library_search().to_string();
                if result.state.library_search != latest {
                    app.manage.library_search = latest;
                    if window.get_show_manage() {
                        submit_manage_db(window, app, "manage-library-search");
                    }
                    return;
                }
                pull_manage_account_form(window, app);
                pull_manage_schedule_form(window, app);
                let selected = app.manage.selected_library_id();
                app.manage.library = result.state.library;
                app.manage.library_status = result.state.library_status;
                app.manage.selected_library = app
                    .manage
                    .library
                    .iter()
                    .position(|record| {
                        record.get("id").and_then(serde_json::Value::as_i64) == selected
                    })
                    .map_or(-1, |index| index as i32);
            } else {
                app.manage = result.state;
            }
            if let Some(active) = result.active {
                app.active_account_profile_id = active;
                app.controller.active_account_profile_id = active;
                app.sync_account_context();
            }
            push_manage(window, app);
        }
        Err(mpsc::TryRecvError::Empty) => app.manage_db = Some(receiver),
        Err(mpsc::TryRecvError::Disconnected) => {
            window.set_manage_db_busy(false);
            app.controller
                .append_log("[manage] database request stopped unexpectedly");
        }
    }
}

fn handle_manage_action(window: &AppWindow, app_arc: &Arc<Mutex<App>>, action: &str) {
    let Ok(mut app) = app_arc.lock() else {
        return;
    };
    if app.manage_db.is_some() || app.closing_requested {
        return;
    }
    pull_manage_account_form(window, &mut app);
    pull_manage_schedule_form(window, &mut app);
    let confirmation = Arc::clone(&app.confirm_state);
    let mut confirm = |title: &str, prompt: &str| lock(&confirmation).request(title, prompt);
    match action {
        "manage-tab-0" | "manage-tab-1" | "manage-tab-2" | "manage-tab-3" | "manage-tab-4"
        | "manage-tab-5" => {
            if let Some(tab) = action
                .strip_prefix("manage-tab-")
                .and_then(|v| v.parse::<i32>().ok())
            {
                app.manage.active_tab = tab;
            }
            if matches!(app.manage.active_tab, 1 | 2 | 4) {
                submit_manage_db(window, &mut app, action);
            }
        }
        "manage-account-new" => pages::manage::new_account(&mut app.manage),
        "manage-account-browse-cookie" => {
            drop(app);
            spawn_and_post(
                window,
                app_arc,
                move || {
                    rfd::FileDialog::new()
                        .add_filter("Cookies", &["txt"])
                        .pick_file()
                },
                |window, app, picked| {
                    if let Some(path) = picked {
                        app.manage.account_form.cookie_file = path.to_string_lossy().into_owned();
                        app.manage.account_status =
                            "Cookie file selected; save the profile to apply it.".to_owned();
                        push_manage(window, app);
                    }
                },
            );
            return;
        }
        "manage-account-new-cache" => {
            let category = app.manage.account_form.site.trim();
            let category = if category.is_empty() {
                "account"
            } else {
                category
            };
            let old = app.manage.account_form.cache_file.trim();
            if !old.is_empty()
                && std::path::Path::new(old).is_file()
                && !confirm(
                    "Use a new private cache",
                    "The old cache will remain on disk until you clear or delete it. Continue?",
                )
            {
                app.manage.account_status = "Cancelled.".to_owned();
            } else {
                match gdl_manage::default_account_cache_path(category) {
                    Ok(path) => {
                        app.manage.account_form.cache_file = path.to_string_lossy().into_owned();
                        app.manage.account_status =
                            "New private cache path selected; save the profile to apply it."
                                .to_owned();
                    }
                    Err(error) => {
                        app.manage.account_status =
                            format!("Could not prepare private cache path: {error}")
                    }
                }
            }
        }
        "manage-account-oauth" => {
            use gdl_manage::accounts::{AccountActionOutcome, prepare_account_action};
            let Some(record) = usize::try_from(app.manage.selected_account)
                .ok()
                .and_then(|index| app.manage.accounts.get(index))
                .cloned()
            else {
                app.manage.account_status = "Select a saved account profile first.".to_owned();
                push_manage(window, &mut app);
                return;
            };
            match prepare_account_action(
                &app.controller.gdl_cmd,
                app.controller.config_path.as_deref(),
                &record,
                "oauth",
                &mut confirm,
            ) {
                AccountActionOutcome::Ready(prepared) => {
                    let argv = prepared.argv;
                    let site = prepared.oauth_site;
                    drop(app);
                    pages::composer::open_account_oauth(window, app_arc, argv, &site);
                    return;
                }
                AccountActionOutcome::Warning(message) => {
                    app.manage.account_status = format!("{}: {}", message.title, message.message);
                }
                AccountActionOutcome::Cancelled => {
                    app.manage.account_status = "Cancelled.".to_owned()
                }
            }
        }
        "manage-account-clear-site-cache" => {
            run_manage_cache_action(window, app_arc, &mut app, "clear_site", &mut confirm);
        }
        "manage-schedule-new" => pages::manage::new_schedule(&mut app.manage),
        "manage-account-save"
        | "manage-account-use"
        | "manage-account-forget-secret"
        | "manage-account-delete"
        | "manage-schedule-save"
        | "manage-schedule-toggle"
        | "manage-schedule-delete"
        | "manage-schedule-advance"
        | "manage-schedule-defer"
        | "manage-library-refresh"
        | "manage-library-search"
        | "manage-library-add-queue"
        | "manage-library-delete"
        | "manage-history-refresh" => {
            submit_manage_db(window, &mut app, action);
            return;
        }
        "manage-library-queue" => {
            let (added, account) = {
                let App {
                    manage, controller, ..
                } = &mut *app;
                pages::manage::queue_selected_library(manage, controller)
            };
            if added > 0 {
                app.active_account_profile_id = account;
                app.controller.active_account_profile_id = account;
                window.set_commands_text(app.controller.editor_text.clone().into());
                window.set_show_manage(false);
                app.models_dirty = true;
            }
        }
        "manage-schedule-use-current" => {
            app.manage.schedule_command = window.get_commands_text().to_string();
        }
        "manage-open-config-folder" => match app.controller.config_path.clone() {
            Some(path) if !path.trim().is_empty() => {
                let parent = gdl_core::safe_expand_path(&path);
                if let Some(parent) = parent.parent() {
                    let opened = gdl_core::open_path(parent);
                    app.controller.append_log(&format!(
                        "[config] open config folder: {}",
                        if opened { "ok" } else { "failed" }
                    ));
                }
            }
            _ => {
                window.set_message_title("Config folder".into());
                window.set_message_text(
                    "Create or import a config through Config Maker first.".into(),
                );
                window.set_show_message(true);
            }
        },
        "manage-open-releases" => {
            let opener = if cfg!(windows) {
                "explorer"
            } else if cfg!(target_os = "macos") {
                "open"
            } else {
                "xdg-open"
            };
            match std::process::Command::new(opener)
                .arg("https://github.com/Halo1211/GdlScrape/releases")
                .spawn()
            {
                Ok(mut child) => {
                    // Never drop an unreaped child (zombie on Unix).
                    std::thread::spawn(move || {
                        let _ = child.wait();
                    });
                }
                Err(error) => app
                    .controller
                    .append_log(&format!("[ui] Could not open the release page: {error}")),
            }
        }
        "manage-cache-status"
        | "manage-cache-clear-expired"
        | "manage-cache-clear-all"
        | "manage-cache-vacuum" => {
            let cache_action = match action {
                "manage-cache-status" => "status",
                "manage-cache-clear-expired" => "clear_expired",
                "manage-cache-clear-all" => "clear_all",
                _ => "vacuum",
            };
            run_manage_cache_action(window, app_arc, &mut app, cache_action, &mut confirm);
        }
        "manage-inbox-settings" => {
            app.clipboard_inbox.enabled = window.get_manage_inbox_enabled();
            app.clipboard_inbox.allowed_hosts =
                window.get_manage_inbox_allowed_hosts().trim().to_owned();
            app.clipboard_inbox.reset();
        }
        "manage-app-refresh" => {
            // Re-detect the executable/ready state now, and re-probe the
            // gallery-dl module version off the GUI thread; push_manage at
            // the end of this function re-renders the summary with the
            // refreshed values.
            let _ = app.controller.refresh_env();
            let gdl_cmd = app.controller.gdl_cmd.clone();
            spawn_and_post(
                window,
                app_arc,
                move || pages::manage::probe_module_version(&gdl_cmd),
                |window, app, version| {
                    app.manage.module_version = version;
                    push_manage(window, app);
                },
            );
        }
        _ => {}
    }
    push_manage(window, &mut app);
    refresh(window, &mut app, false);
}

fn handle_link_builder_action(window: &AppWindow, app_arc: &Arc<Mutex<App>>, action: &str) {
    let Ok(mut app) = app_arc.lock() else {
        return;
    };
    let indonesian = window.get_indonesian();
    pull_link_builder(window, &mut app);
    match action {
        "link-example" => {
            let specs = pages::link_builder::field_specs(
                &app.link_builder.site_key,
                &app.link_builder.mode_key,
                indonesian,
            );
            for (i, spec) in specs.iter().enumerate().take(3) {
                app.link_builder.fields[i] = spec.2.clone();
            }
            if app.link_builder.batch && !specs.is_empty() {
                app.link_builder.batch_text = specs
                    .iter()
                    .map(|s| s.2.as_str())
                    .collect::<Vec<_>>()
                    .join(" | ");
            }
            pages::link_builder::store_draft(&mut app.link_builder);
        }
        "link-clear" => {
            app.link_builder.fields = Default::default();
            app.link_builder.batch = false;
            app.link_builder.batch_text.clear();
            pages::link_builder::store_draft(&mut app.link_builder);
        }
        "link-paste" => match pages::composer::read_clipboard_text() {
            Ok(text) => {
                let text = text.trim().to_owned();
                if text.is_empty() {
                    app.link_builder.note = if indonesian {
                        "Salin tautan situs lengkap terlebih dahulu, lalu tempel di sini."
                            .to_owned()
                    } else {
                        "Copy a complete website URL first, then paste here.".to_owned()
                    };
                } else {
                    // Like Python's paste_links: reset to auto-detect + URL
                    // mode, then store the pasted content as this recipe's
                    // draft so sync_state cannot overwrite it with an old one.
                    app.link_builder.site_key.clear();
                    app.link_builder.mode_key = "url".to_owned();
                    if text.lines().count() > 1 {
                        app.link_builder.batch = true;
                        app.link_builder.batch_text = text;
                    } else {
                        app.link_builder.batch = false;
                        app.link_builder.fields[0] = text;
                    }
                    pages::link_builder::store_draft(&mut app.link_builder);
                    pages::link_builder::sync_state(&mut app.link_builder, indonesian);
                }
            }
            Err(error) => {
                app.link_builder.note = error;
            }
        },
        "link-copy" => {
            if !app.link_builder.preview.trim().is_empty() {
                app.link_builder.note =
                    match pages::composer::copy_to_clipboard(&app.link_builder.preview) {
                        Ok(()) => if indonesian {
                            "Tautan disalin ke clipboard."
                        } else {
                            "Links copied to clipboard."
                        }
                        .to_owned(),
                        Err(error) => error,
                    };
                app.controller.append_log("[link-builder] copy requested.");
            }
        }
        "link-add" => {
            if app.controller.is_busy() {
                app.link_builder.note = if indonesian {
                    "Hentikan unduhan yang berjalan sebelum menambah tautan.".to_owned()
                } else {
                    "Stop the current download before adding links.".to_owned()
                };
            } else if !app.link_builder.preview.trim().is_empty() {
                let mut added = 0usize;
                let mut lines: Vec<String> = app
                    .controller
                    .editor_text
                    .lines()
                    .map(str::to_owned)
                    .filter(|l| !l.trim().is_empty())
                    .collect();
                for line in app.link_builder.preview.lines() {
                    let line = line.trim();
                    if line.is_empty() {
                        continue;
                    }
                    if !lines.iter().any(|existing| existing.trim() == line) {
                        lines.push(line.to_owned());
                        added += 1;
                    }
                }
                let new_text = lines.join("\n");
                if !app.controller.replace_editor_text(new_text.clone()) {
                    app.link_builder.note = if indonesian {
                        "Antrean tidak bisa diperbarui. Periksa batas antrean.".to_owned()
                    } else {
                        "Could not update the queue. Check the queue limits.".to_owned()
                    };
                    push_link_builder(window, &mut app);
                    return;
                }
                window.set_commands_text(new_text.into());
                app.models_dirty = true;
                app.link_builder.note = if indonesian {
                    format!(
                        "Ditambahkan {added} tautan baru ke daftar unduhan. Tautan yang sudah ada dilewati. Atur unduhan, lalu tambahkan job ke antrean."
                    )
                } else {
                    format!(
                        "Added {added} new link(s) to the download list. Existing links were skipped. Choose your download settings, then add the jobs to the queue."
                    )
                };
            }
        }
        "link-import" => {
            // Both the modal dialog and the file read move to a worker
            // thread, like the other import actions.
            drop(app);
            spawn_and_post(
                window,
                app_arc,
                move || {
                    let path = rfd::FileDialog::new()
                        .add_filter("Text", &["txt"])
                        .pick_file()?;
                    Some(gdl_core::read_text_safely(&path))
                },
                move |window, app, result| {
                    let Some(read) = result else {
                        return;
                    };
                    match read {
                        Ok(text) => {
                            let rows: Vec<(usize, String)> = text
                                .lines()
                                .enumerate()
                                .filter_map(|(i, line)| {
                                    let v = line.trim();
                                    (!v.is_empty()).then(|| (i + 1, v.to_owned()))
                                })
                                .take(201)
                                .collect();
                            if rows.is_empty() {
                                app.link_builder.note = if indonesian {
                                    "File tidak berisi tautan.".to_owned()
                                } else {
                                    "The file contains no links.".to_owned()
                                };
                            } else if rows.len() > 200 {
                                app.link_builder.note = if indonesian {
                                    "Gunakan paling banyak 200 target per batch".to_owned()
                                } else {
                                    "Use at most 200 targets per batch".to_owned()
                                };
                            } else {
                                let mut links = Vec::new();
                                let mut err = None;
                                for (index, value) in &rows {
                                    match gdl_links::validate_url_shape(value) {
                                        Ok(url) => {
                                            if !links.contains(&url) {
                                                links.push(url);
                                            }
                                        }
                                        Err(e) => {
                                            let prefix = if indonesian {
                                                format!("Baris {index}: ")
                                            } else {
                                                format!("Line {index}: ")
                                            };
                                            err = Some(prefix + &e.to_string());
                                            break;
                                        }
                                    }
                                }
                                if let Some(e) = err {
                                    app.link_builder.note = if indonesian {
                                        format!("Tidak dapat mengimpor tautan: {e}")
                                    } else {
                                        format!("Could not import links: {e}")
                                    };
                                } else {
                                    app.link_builder.site_key.clear();
                                    app.link_builder.mode_key = "url".to_owned();
                                    app.link_builder.batch = links.len() > 1;
                                    app.link_builder.batch_text = links.join("\n");
                                    app.link_builder.fields[0] = if links.len() == 1 {
                                        links[0].clone()
                                    } else {
                                        String::new()
                                    };
                                    pages::link_builder::store_draft(&mut app.link_builder);
                                }
                            }
                        }
                        Err(msg) => {
                            app.link_builder.note = if indonesian {
                                format!("Tidak dapat mengimpor tautan: {msg}")
                            } else {
                                format!("Could not import links: {msg}")
                            };
                        }
                    }
                    push_link_builder(window, app);
                    refresh(window, app, false);
                },
            );
            return;
        }
        "link-export" => {
            if !app.link_builder.preview.trim().is_empty() {
                let content = app.link_builder.preview.clone();
                let count = content.lines().filter(|l| !l.trim().is_empty()).count();
                drop(app);
                spawn_and_post(
                    window,
                    app_arc,
                    move || {
                        let path = rfd::FileDialog::new()
                            .set_file_name("links.txt")
                            .save_file()?;
                        let text = format!("{content}\n");
                        Some(
                            gdl_core::atomic_write_text(&path, &text)
                                .map(|()| count)
                                .map_err(|error| {
                                    gdl_core::redact_sensitive_text(&error.to_string())
                                }),
                        )
                    },
                    move |window, app, result| {
                        let Some(write) = result else {
                            return;
                        };
                        app.link_builder.note = match write {
                            Ok(count) => {
                                if indonesian {
                                    format!("{count} tautan unik berhasil diekspor.")
                                } else {
                                    format!("Exported {count} unique link(s).")
                                }
                            }
                            Err(msg) => {
                                if indonesian {
                                    format!("Tidak dapat mengekspor tautan: {msg}")
                                } else {
                                    format!("Could not export links: {msg}")
                                }
                            }
                        };
                        push_link_builder(window, app);
                        refresh(window, app, false);
                    },
                );
                return;
            }
        }
        "link-configure" => {
            window.set_message_title(
                if indonesian {
                    "Config situs"
                } else {
                    "Site config"
                }
                .into(),
            );
            window.set_message_text(if indonesian {
                "Buka Config Maker dari tab Config untuk mengedit config situs terdeteksi.".to_owned()
            } else {
                "Open Config Maker from the Config tab to edit the detected site's saved config.".to_owned()
            }.into());
            window.set_show_message(true);
        }
        _ => {}
    }
    push_link_builder(window, &mut app);
    refresh(window, &mut app, false);
}

/// Dashboard pages reached from the Manage dialog (the dashboard tab bar
/// only carries TRANSFER/LOG/WORKERS/HISTORY, as in Python; the legacy
/// Run/Tools/System side pages live behind Manage / Feature Hub / Config).
/// Tools is page 5 and System is page 6 in `DashboardView`.
fn dashboard_page_for_action(action: &str) -> Option<i32> {
    match action {
        "show-tools-page" => Some(5),
        "show-system-page" => Some(6),
        _ => None,
    }
}

fn handle_action(window: &AppWindow, app_arc: &Arc<Mutex<App>>, action: &str) {
    if let Ok(app) = app_arc.lock() {
        lock(&app.confirm_state).context = Some(action.to_owned());
    }
    handle_action_inner(window, app_arc, action);
    if let Ok(app) = app_arc.lock() {
        let mut state = lock(&app.confirm_state);
        state.context = None;
        state.disarm();
    }
    present_pending_confirm(window, app_arc, action);
}

#[allow(clippy::too_many_lines)]
fn handle_action_inner(window: &AppWindow, app_arc: &Arc<Mutex<App>>, action: &str) {
    if action == "screen-dialog-close" {
        window.set_screen_dialog_kind(0);
        return;
    }
    if action == "open-config" {
        let Ok(app) = app_arc.lock() else { return };
        // The System page field is the value the user just typed; the
        // controller copy is only synced on other actions.
        let path = window.get_config_path_text().to_string();
        if !path.is_empty()
            && !gdl_core::safe_expand_path(&path).exists()
            && !lock(&app.confirm_state).request(
                if app.controller.ui_is_indonesian() {
                    "Buat config?"
                } else {
                    "Create config?"
                },
                if app.controller.ui_is_indonesian() {
                    "File config belum ada. Buat sekarang?"
                } else {
                    "The config file does not exist. Create it now?"
                },
            )
        {
            return;
        }
    }
    if action == "exit-app" {
        if let Ok(mut app) = app_arc.lock() {
            begin_close(&mut app);
        }
        return;
    }
    if app_arc.lock().is_ok_and(|app| app.closing_requested) {
        return;
    }
    if action == "apply-output-by-tag" {
        if let Ok(mut app) = app_arc.lock()
            && let Some((original, text)) = app.pending_output_by_tag.take()
        {
            if !pages::tools::output_by_tag_queue_is_current(window, &app, &original) {
                pages::tools::show_output_by_tag_conflict(window);
                return;
            }
            let enabled: Vec<bool> = app.controller.jobs.iter().map(|job| job.enabled).collect();
            if !app.controller.replace_editor_text(text.clone()) {
                show_first_message(window, &mut app);
                return;
            }
            for (job, enabled) in app.controller.jobs.iter_mut().zip(enabled) {
                job.enabled = enabled;
            }
            app.controller.update_counts();
            window.set_commands_text(text.into());
            app.controller.append_log("[queue] output-by-tag applied");
            app.models_dirty = true;
            refresh(window, &mut app, true);
        }
        return;
    }
    if action == "toggle-theme-action" {
        let dark = !window.global::<Theme>().get_dark();
        apply_theme_choice(window, app_arc, dark);
        return;
    }
    if action == "help" {
        window.set_show_help_center(true);
        return;
    }
    if action == "feature-hub" {
        window.set_show_manage(false);
        window.set_show_feature_hub(true);
        return;
    }
    if let Some(page) = dashboard_page_for_action(action) {
        window.set_show_manage(false);
        window.set_active_page(page);
        return;
    }
    if action == "manage" {
        let _labels = pages::manage::management_tabs(window.get_indonesian());
        let _site_validation = pages::manage::validate_account_site("", &[]);
        if let Ok(mut app) = app_arc.lock() {
            pull_manage_account_form(window, &mut app);
            pull_manage_schedule_form(window, &mut app);
            submit_manage_db(window, &mut app, "manage");
            push_manage(window, &mut app);
        }
        window.set_show_manage(true);
        return;
    }
    if action.starts_with("manage-") && action != "manage-history-clear" {
        handle_manage_action(window, app_arc, action);
        return;
    }
    if action == "link-builder" {
        if let Ok(mut app) = app_arc.lock() {
            push_link_builder(window, &mut app);
        }
        window.set_show_link_builder(true);
        return;
    }
    if action.starts_with("link-") {
        handle_link_builder_action(window, app_arc, action);
        return;
    }
    // Download Composer (ADD DOWNLOADS) and Config Builder (dashboard
    // CONFIG) share one dialog; CONFIG opens it in config-only mode.
    if action == "composer" {
        pages::composer::open_composer(window, app_arc, false);
        return;
    }
    if action == "config" {
        pages::composer::open_composer(window, app_arc, true);
        return;
    }
    if action.starts_with("composer-") {
        pages::composer::handle_composer_action(window, app_arc, action);
        return;
    }
    if action == "focus-editor" {
        window.set_active_page(0);
        return;
    }
    if action == "queue-options" {
        if let Ok(app) = app_arc.lock() {
            if app.controller.is_busy() {
                window.set_message_title("Queue busy".into());
                window.set_message_text(
                    "Queue options cannot be changed while downloads are running.".into(),
                );
                window.set_show_message(true);
                return;
            }
            window.set_queue_option_name("".into());
            window.set_queue_option_value("".into());
            window.set_queue_filter_expression("".into());
        }
        window.set_show_queue_options(true);
        return;
    }
    if action == "queue-options-cancel" {
        window.set_show_queue_options(false);
        return;
    }
    if action == "queue-options-apply" {
        let option = window.get_queue_option_name().to_string();
        let value = window.get_queue_option_value().to_string();
        let filter = window.get_queue_filter_expression().to_string();
        if let Ok(mut app) = app_arc.lock() {
            if app.controller.is_busy() {
                window.set_message_title("Queue busy".into());
                window.set_message_text(
                    "Queue options cannot be changed while downloads are running.".into(),
                );
                window.set_show_message(true);
                return;
            }
            let mut args = Vec::new();
            if !option.trim().is_empty() {
                match gdl_manage::option_arguments(option.trim(), true, &value) {
                    Ok(value) => args.push(value),
                    Err(error) => {
                        window.set_message_title("Invalid queue option".into());
                        window.set_message_text(error.into());
                        window.set_show_message(true);
                        return;
                    }
                }
            }
            if !filter.trim().is_empty() {
                args.push(gdl_manage::filter_arguments(filter.trim()));
            }
            if args.is_empty() {
                window.set_message_title("Invalid queue option".into());
                window.set_message_text("Enter an option or filter expression.".into());
                window.set_show_message(true);
                return;
            }
            let extra = args.join(" ");
            match gdl_manage::apply_queue_arguments(&window.get_commands_text(), &extra) {
                Ok(candidate) => {
                    if !app.controller.replace_editor_text(candidate.clone()) {
                        show_first_message(window, &mut app);
                        return;
                    }
                    window.set_commands_text(candidate.into());
                    app.models_dirty = true;
                    refresh(window, &mut app, true);
                    window.set_show_queue_options(false);
                }
                Err(error) => {
                    window.set_message_title("Invalid queue".into());
                    window.set_message_text(gdl_core::redact_sensitive_text(&error).into());
                    window.set_show_message(true);
                }
            }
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
                gdl_cmd: window.get_gdl_cmd_text().to_string(),
                config_path: Some(window.get_config_path_text().to_string())
                    .filter(|value| !value.is_empty()),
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
                workers: app.controller.worker_count_setting,
                compact_mode: window.get_compact_mode(),
            },
        )
    };
    match action {
        "download"
        | "pause"
        | "retry"
        | "cancel-row"
        | "stop"
        | "resume-unfinished"
        | "clear-input"
        | "dedupe"
        | "preview"
        | "dry-run"
        | "group-sort"
        | "sort-service"
        | "sort-tag"
        | "retry-strategy"
        | "rate-policy"
        | "toggle-audit"
        | "queue-copy-url"
        | "queue-copy-command"
        | "queue-open-destination"
        | "queue-retry-selected"
        | "queue-move-up"
        | "queue-move-down"
        | "queue-move-top"
        | "queue-move-bottom"
        | "queue-delete-selected" => {
            handle_controller_action(window, app_arc, action, &snapshot);
        }
        "import" | "paste" | "composer" | "manage" | "help-copy" | "help-export-txt"
        | "help-export-csv" | "help-export-xlsx" => {
            pages::dashboard::handle_dashboard_action(window, app_arc, action, app_dir.clone());
        }
        "choose-output" | "templates" | "import-preview" | "save-session" | "save-profile"
        | "load-session" | "load-profile" | "settings-snapshot" => {
            pages::run::handle_run_action(window, app_arc, action, app_dir.clone());
        }
        "export-snapshot"
        | "notify-finished"
        | "command-builder"
        | "config-guide"
        | "service-policy-editor"
        | "retry-strategy-editor" => {
            pages::reports::handle_reports_action(
                window,
                app_arc,
                action,
                &snapshot,
                app_dir.clone(),
            );
        }
        "output-by-tag" | "export-failed" | "export-logs" | "analyze-logs" | "export-error-csv"
        | "error-html" | "audit-html" | "export-txt" | "archive-help" | "archive-path"
        | "archive-config" | "backup-config" | "backup-app-data" | "scan-output" => {
            pages::tools::handle_tools_action(window, app_arc, action, &snapshot, app_dir.clone());
        }
        "open-output" | "config" | "health" | "version" | "validate-config" | "open-config"
        | "set-gdl" | "choose-config" | "open-app-data" | "config-template"
        | "dependency-helper" => {
            pages::system::handle_system_action(
                window,
                app_arc,
                action,
                &snapshot,
                app_dir.clone(),
            );
        }
        "history-refresh" | "history-clear" | "manage-history-clear" => {
            pages::history::handle_history_action(window, app_arc, action, store.clone());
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

pub(crate) struct ActionSnapshot {
    pub editor_text: String,
    pub output_dir: String,
    pub gdl_cmd: String,
    pub config_path: Option<String>,
    pub cookies: String,
    pub retries: i64,
    pub jobs: Vec<DownloadJob>,
    pub failed: std::collections::BTreeSet<usize>,
    pub stopped: std::collections::BTreeSet<usize>,
    pub cancelled: std::collections::BTreeSet<usize>,
    pub results: BTreeMap<usize, JobResult>,
    pub log_lines: Vec<String>,
    pub indonesian: bool,
    pub audit_mode: bool,
    pub workers: usize,
    pub compact_mode: bool,
}

#[allow(clippy::too_many_lines)]
fn handle_controller_action(
    window: &AppWindow,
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
    if !app.controller.is_busy() {
        app.controller.editor_text = snapshot.editor_text.clone();
    }
    match action {
        "download" | "pause" | "cancel-row" | "retry" | "stop" => {
            pages::run::run_controller_action(window, &mut app, action, snapshot);
            if action == "download" {}
        }
        "clear-input" => pages::dashboard::clear_input_controller_action(window, &mut app),
        "toggle-audit" => {
            pages::dashboard::toggle_audit_controller_action(window, &mut app, snapshot);
        }
        "preview" => pages::transfers::preview_controller_action(window, &mut app, snapshot),
        "dedupe" => pages::transfers::dedupe_controller_action(window, &mut app),
        "queue-copy-url"
        | "queue-copy-command"
        | "queue-open-destination"
        | "queue-retry-selected"
        | "queue-move-up"
        | "queue-move-down"
        | "queue-move-top"
        | "queue-move-bottom"
        | "queue-delete-selected" => {
            pages::transfers::queue_context_controller_action(window, &mut app, action, snapshot);
        }
        "resume-unfinished" | "dry-run" | "group-sort" | "sort-service" | "sort-tag"
        | "retry-strategy" | "rate-policy" => {
            pages::tools::tools_controller_action(window, &mut app, action);
        }
        _ => {}
    }
    show_first_message(window, &mut app);
    let dirty = app.models_dirty;
    refresh(window, &mut app, dirty);
}

pub(crate) fn write_text_and_report(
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

pub fn main() -> std::process::ExitCode {
    set_process_dpi_aware();
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Engine arguments belong to gallery-dl, even when they resemble our
    // screenshot flags. Dispatch before parsing any application arguments.
    if engine_mode(&args) {
        let forwarded: Vec<String> = args.into_iter().skip(1).collect();
        let command = external_gallery_dl_command();
        let mut argv = gdl_core::command_string_to_argv(Some(&command));
        if argv.is_empty() {
            argv.push("gallery-dl".to_owned());
        }
        let executable = argv.remove(0);
        return match std::process::Command::new(executable)
            .args(argv)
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
    let screen = match requested_screen(&args) {
        Ok(screen) => screen,
        Err(message) => {
            eprintln!("{message}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let screenshot = match requested_screenshot(&args) {
        Ok(screenshot) => screenshot,
        Err(message) => {
            eprintln!("{message}");
            return std::process::ExitCode::FAILURE;
        }
    };
    if screen.is_some() {
        // Screen-parity captures are taken at devicePixelRatio 1 (like the
        // PySide6 references); pin Slint's scale factor before any window
        // is created so logical pixels map 1:1 to capture pixels.
        // SAFETY: this runs at process start, before any thread or window
        // is created, so no other thread can read the environment racing
        // with this write.
        unsafe {
            std::env::set_var("SLINT_SCALE_FACTOR", "1");
        }
    }
    if let Err(error) = run_gui(screen.as_deref(), screenshot.as_deref()) {
        eprintln!("Unable to start GdlScrape: {error}");
        std::process::ExitCode::FAILURE
    } else {
        std::process::ExitCode::SUCCESS
    }
}

#[cfg(windows)]
fn set_process_dpi_aware() {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn SetProcessDPIAware() -> i32;
    }
    // This must happen before Slint/winit creates the first HWND, so the
    // screen-parity runner's requested dimensions stay in physical pixels.
    unsafe {
        let _ = SetProcessDPIAware();
    }
}

#[cfg(not(windows))]
fn set_process_dpi_aware() {}

fn requested_screen(args: &[String]) -> Result<Option<String>, String> {
    let mut requested = std::env::var("GDL_SCREEN").ok();
    let mut index = 0;
    while index < args.len() {
        if args[index] == "--screen" {
            let value = args
                .get(index + 1)
                .filter(|value| !value.starts_with("--"))
                .ok_or_else(|| "Usage: GdlScrape.exe [--screen <name>]".to_owned())?;
            requested = Some(value.clone());
            index += 1;
        }
        index += 1;
    }
    Ok(requested)
}

/// `--screenshot <out.png>`: render the configured screen off-screen and save
/// it instead of entering the interactive event loop.  This is used by the
/// screen-parity runner so captures do not depend on the window fitting on the
/// physical desktop, its on-screen position, or the compositor.
fn requested_screenshot(args: &[String]) -> Result<Option<PathBuf>, String> {
    let mut requested = None;
    let mut index = 0;
    while index < args.len() {
        if args[index] == "--screenshot" {
            let value = args
                .get(index + 1)
                .filter(|value| !value.starts_with("--"))
                .ok_or_else(|| {
                    "Usage: GdlScrape.exe [--screen <name>] [--screenshot <out.png>]".to_owned()
                })?;
            requested = Some(PathBuf::from(value));
            index += 1;
        }
        index += 1;
    }
    Ok(requested)
}

fn composer_screen(name: &str) -> Option<(bool, i32, i32)> {
    if name.starts_with("43_") {
        return None;
    }
    let config = name.starts_with("44_config_builder_")
        || name.starts_with("45_config_builder_")
        || name.starts_with("46_config_builder_")
        || name.starts_with("47_config_builder_")
        || name.starts_with("48_config_builder_")
        || name.starts_with("49_config_builder_")
        || name.starts_with("50_config_builder_")
        || name.starts_with("51_config_builder_")
        || name.starts_with("52_config_builder_")
        || name.starts_with("53_config_builder_")
        || name.starts_with("54_config_builder_")
        || name.starts_with("66_config_builder_");
    let (tab, preview) = if config {
        let number = name.get(..2)?.parse::<i32>().ok()?;
        match number {
            44 => (0, 1),
            45 => (1, 1),
            46 => (2, 1),
            47 => (3, 1),
            48 => (4, 1),
            49 => (5, 1),
            50 => (6, 1),
            51 => (6, 0),
            52 => (6, 1),
            53 => (6, 2),
            54 => (6, 3),
            // Screen 66 is Config Builder opened on the Start here tab with
            // preview tab 0 selected.
            66 => (0, 0),
            _ => return None,
        }
    } else {
        let number = name.get(..2)?.parse::<i32>().ok()?;
        match number {
            34 => (0, 0),
            35 => (1, 0),
            36 => (2, 0),
            37 => (3, 0),
            38 => (4, 0),
            39 => (5, 0),
            40 => (5, 0),
            41 => (5, 2),
            42 => (5, 3),
            _ => return None,
        }
    };
    Some((config, tab, preview))
}

type SchedulePollResult = Result<
    (
        Option<gdl_manage::scheduler::ClaimedSchedule>,
        Option<String>,
    ),
    String,
>;

fn poll_schedule(window: &AppWindow, app: &mut App) {
    if let Some(receiver) = app.schedule_poll.take() {
        match receiver.try_recv() {
            Ok(Ok((schedule, notice))) => {
                if let Some(notice) = notice {
                    app.controller.append_log(&format!("[scheduler] {notice}"));
                }
                if let Some(schedule) = schedule {
                    apply_claimed_schedule(window, app, schedule);
                }
            }
            Err(mpsc::TryRecvError::Empty) => {
                app.schedule_poll = Some(receiver);
                return;
            }
            Ok(Err(error)) => app.controller.append_log(&format!("[scheduler] {error}")),
            Err(mpsc::TryRecvError::Disconnected) => {
                app.controller
                    .append_log("[scheduler] background schedule check stopped");
            }
        }
    }
    if !app.closing_requested
        && !app.controller.is_busy()
        && app.controller.delayed_start_at.is_none()
        && app.last_schedule_poll.elapsed() >= SCHEDULE_POLL_INTERVAL
        && let Some(worker) = &app.persistence
    {
        app.last_schedule_poll = Instant::now();
        match worker.request(gdl_manage::scheduler::claim_next_schedule) {
            Ok(receiver) => app.schedule_poll = Some(receiver),
            Err(error) => app.controller.append_log(&format!("[scheduler] {error}")),
        }
    }
}

fn apply_claimed_schedule(
    window: &AppWindow,
    app: &mut App,
    schedule: gdl_manage::scheduler::ClaimedSchedule,
) {
    let run = schedule.run;
    if app.closing_requested
        || app.controller.is_busy()
        || app.controller.delayed_start_at.is_some()
        || window.get_show_confirm()
    {
        if let Some(worker) = &app.persistence {
            let _ = worker.submit(move |store| {
                let _ =
                    store.finish_schedule_claim(run.schedule_id, run.claim, run.due_at, None, true);
            });
        }
        return;
    }
    if !app.controller.flush_pending_text_edits() {
        app.controller
            .append_log("[scheduler] manual queue could not be parsed; retrying in 5 minutes");
        return;
    }
    let controller = &mut app.controller;
    controller.scheduled_queue_state = Some(controller.capture_queue_state());
    controller.scheduled_queue_restore = Some(controller.editor_text.clone());
    controller.jobs.clear();
    controller.editor_text = schedule.command_text;
    window.set_commands_text(controller.editor_text.as_str().into());
    controller.append_log(&format!("[scheduler] starting: {}", schedule.name));
    app.sync_account_context();
    lock(&app.account_context).scheduled = Some(run);
    lock(&app.confirm_state).context = Some(SCHEDULE_CONFIRM_CONTEXT.to_owned());
    let started = app.controller.start_download_now_with(
        &format!("schedule:{}", run.schedule_id),
        schedule.account_id,
        true,
    );
    lock(&app.confirm_state).context = None;
    lock(&app.account_context).scheduled = None;
    if !started {
        app.controller.restore_queue_after_scheduled_run();
        window.set_commands_text(app.controller.editor_text.as_str().into());
        app.controller
            .append_log("[scheduler] start failed; retrying in 5 minutes");
    }
    app.models_dirty = true;
}

fn run_gui(screen: Option<&str>, screenshot: Option<&Path>) -> Result<(), slint::PlatformError> {
    let window = AppWindow::new()?;
    if screen.is_some() {
        window.set_screen_mode(true);
    }
    // Dark first, like Python (`application.py` sets the dark palette/QSS
    // before the window exists); a theme saved in the autosave overrides
    // this during session restoration.
    window.global::<Theme>().set_dark(true);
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
        pages::log::sync_log_filter_items(&window, &mut app);
        // Screen-parity captures start from a fresh profile whose log is
        // empty (the placeholder shows); the shortcuts hint still reaches
        // the status bar text.  Normal launches keep the log line.
        if screen.is_none() {
            app.controller
                .append_log(&format!("[shortcuts] {}", shortcut_bindings_text()));
        }
        if let Some(path) = QueueController::default_autosave_path() {
            // Establish the initial settings before recovery or UI callbacks
            // can replace the queue. The file read is size-bounded.
            let mut logs = Vec::new();
            gdl_reports::load_autosave_silently(
                &path,
                &mut |value| {
                    if pages::run::apply_session_json(&window, &mut app, &value.to_string()) {
                        app.models_dirty = true;
                        Ok(())
                    } else {
                        Err("invalid session data".to_owned())
                    }
                },
                &mut |line| logs.push(line.to_owned()),
            );
            for line in logs {
                app.controller.append_log(&line);
            }
        }
        refresh(&window, &mut app, true);
    }

    // Discover gallery-dl without delaying window creation. Apply the result
    // only if neither the UI nor controller has acquired a newer value.
    {
        let weak = window.as_weak();
        let done_app = Arc::clone(&app_arc);
        std::thread::spawn(move || {
            let discovered = gdl_core::find_gallery_dl_external().unwrap_or_default();
            let _post = slint::invoke_from_event_loop(move || {
                if discovered.is_empty() {
                    return;
                }
                if let (Some(window), Ok(mut app)) = (weak.upgrade(), done_app.lock())
                    && app.controller.gdl_cmd.is_empty()
                    && window.get_gdl_cmd_text().is_empty()
                {
                    app.controller.gdl_cmd = discovered.clone();
                    window.set_gdl_cmd_text(discovered.into());
                    app.controller.refresh_env();
                    refresh(&window, &mut app, false);
                }
            });
        });
    }

    // Probe the gallery-dl module version on a worker thread (the
    // Application tab shows it like Python's in-process version import).
    if let Ok(app) = app_arc.lock() {
        let gdl_cmd = app.controller.gdl_cmd.clone();
        let weak = window.as_weak();
        let done_app = Arc::clone(&app_arc);
        std::thread::spawn(move || {
            let version = pages::manage::probe_module_version(&gdl_cmd);
            let _post = slint::invoke_from_event_loop(move || {
                if let (Some(window), Ok(mut app)) = (weak.upgrade(), done_app.lock()) {
                    app.manage.module_version = version;
                    if window.get_show_manage() {
                        push_manage(&window, &mut app);
                    }
                }
            });
        });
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
                && !app.controller.is_busy()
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
            if let Some(window) = weak.upgrade() {
                pages::transfers::on_search_edited(&window, &app_cb, &text);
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
                    apply_theme_choice(&window, &app_cb, dark);
                }
                "language" => {
                    let indonesian = value.as_str().eq_ignore_ascii_case("Indonesia");
                    if let Ok(mut app) = app_cb.lock() {
                        apply_language(&window, &mut app, indonesian);
                        refresh(&window, &mut app, true);
                    }
                }
                "cookies" => {
                    if let Ok(mut app) = app_cb.lock() {
                        app.controller.cookies_browser = value.to_string();
                    }
                    // The rail combo is bound one-way, so mirror the choice
                    // into the window property; otherwise sync_settings_from_window
                    // reads the stale value back and reverts it on download.
                    window.set_cookies_value(value.to_string().into());
                }
                "archive" => {
                    if let Ok(mut app) = app_cb.lock() {
                        app.controller.archive_format = value.to_string();
                    }
                    window.set_archive_value(value.to_string().into());
                }
                "part" => {
                    if let Ok(mut app) = app_cb.lock() {
                        app.controller
                            .append_log(&format!("[compression] max per part: {value}"));
                        refresh(&window, &mut app, false);
                    }
                }
                "queue-filter" => {
                    pages::transfers::apply_queue_filter_value(&window, &app_cb, value.as_str());
                }
                "log-filter" => {
                    pages::log::apply_log_filter_value(&window, &app_cb, value.as_str());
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
                            // Also resets a "Worker N" log filter above the
                            // new count, which would hide every line.
                            pages::log::sync_log_filter_items(&window, &mut app);
                        }
                    }
                    "retries" => app.controller.retries_setting = i64::from(value),
                    "delay" => app.controller.delay_minutes = i64::from(value),
                    _ => {}
                }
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
        window.on_row_selected(move |visible_index, control, shift, right_click| {
            if visible_index < 0 {
                return;
            }
            pages::transfers::select_row_with_modifiers(
                &app_cb,
                visible_index,
                control,
                shift,
                right_click,
            );
        });
    }
    {
        let app_cb = Arc::clone(&app_arc);
        let weak = window.as_weak();
        window.on_composer_changed(move || {
            // Recipe changes arrive through the composer-recipe action
            // instead, so this callback only refreshes the preview.
            if let Some(window) = weak.upgrade()
                && let Ok(mut app) = app_cb.lock()
            {
                pages::composer::refresh_preview(&window, &mut app);
            }
        });
    }
    {
        let app_cb = Arc::clone(&app_arc);
        let weak = window.as_weak();
        window.on_composer_site_toggled(move |key, checked| {
            if let Some(window) = weak.upgrade() {
                pages::composer::on_site_toggled(&window, &app_cb, &key, checked);
            }
        });
    }
    {
        let app_cb = Arc::clone(&app_arc);
        let weak = window.as_weak();
        window.on_composer_studio_changed(move |site| {
            if let Some(window) = weak.upgrade() {
                pages::composer::on_studio_changed(&window, &app_cb, &site);
            }
        });
    }
    // Structured-editor globals (Site Config Studio tabs).
    pages::composer::register_editor_callbacks(&window, &app_arc);
    {
        let app_cb = Arc::clone(&app_arc);
        let weak = window.as_weak();
        window.on_link_site_selected(move |value| {
            if let Some(window) = weak.upgrade() {
                window.set_link_site_value(value.clone());
                if let Ok(mut app) = app_cb.lock() {
                    pull_link_builder(&window, &mut app);
                    app.link_builder.mode_key.clear();
                    app.link_builder.fields = Default::default();
                    app.link_builder.batch_text.clear();
                    app.link_builder.batch = false;
                    push_link_builder(&window, &mut app);
                }
            }
        });
    }
    {
        let app_cb = Arc::clone(&app_arc);
        let weak = window.as_weak();
        window.on_link_mode_selected(move |value| {
            if let Some(window) = weak.upgrade() {
                window.set_link_mode_value(value.clone());
                if let Ok(mut app) = app_cb.lock() {
                    pull_link_builder(&window, &mut app);
                    push_link_builder(&window, &mut app);
                }
            }
        });
    }
    {
        let app_cb = Arc::clone(&app_arc);
        let weak = window.as_weak();
        window.on_link_form_changed(move || {
            if let Some(window) = weak.upgrade()
                && let Ok(mut app) = app_cb.lock()
            {
                pull_link_builder(&window, &mut app);
                push_link_builder(&window, &mut app);
            }
        });
    }
    {
        let app_cb = Arc::clone(&app_arc);
        let weak = window.as_weak();
        window.on_manage_account_select(move |index| {
            if let Some(window) = weak.upgrade()
                && let Ok(mut app) = app_cb.lock()
            {
                if app.manage_db.is_some() {
                    return;
                }
                pages::manage::select_account(&mut app.manage, index);
                push_manage(&window, &mut app);
            }
        });
    }
    {
        let app_cb = Arc::clone(&app_arc);
        let weak = window.as_weak();
        window.on_manage_schedule_select(move |index| {
            if let Some(window) = weak.upgrade()
                && let Ok(mut app) = app_cb.lock()
            {
                if app.manage_db.is_some() {
                    return;
                }
                pages::manage::select_schedule(&mut app.manage, index);
                push_manage(&window, &mut app);
            }
        });
    }
    {
        let app_cb = Arc::clone(&app_arc);
        let weak = window.as_weak();
        window.on_manage_library_select(move |index| {
            if let Some(window) = weak.upgrade()
                && let Ok(mut app) = app_cb.lock()
            {
                if app.manage_db.is_some() {
                    return;
                }
                app.manage.selected_library = index;
                push_manage(&window, &mut app);
            }
        });
    }

    // Modal confirmation callbacks: Confirm arms the one-shot approval and
    // re-runs the pending action; Cancel drops it and does nothing.
    {
        let app_cb = Arc::clone(&app_arc);
        let weak = window.as_weak();
        window.on_confirm_confirmed(move || {
            if let Some(window) = weak.upgrade() {
                handle_confirm_approved(&window, &app_cb);
            }
        });
    }
    {
        let app_cb = Arc::clone(&app_arc);
        let weak = window.as_weak();
        window.on_confirm_cancelled(move || {
            if let Some(window) = weak.upgrade() {
                handle_confirm_cancelled(&window, &app_cb);
            }
        });
    }

    // Close confirmation (exit while running) + autosave session.
    {
        let weak = window.as_weak();
        let close_app = Arc::clone(&app_arc);
        window.window().on_close_requested(move || {
            let Some(window) = weak.upgrade() else {
                return slint::CloseRequestResponse::HideWindow;
            };
            let mut should_close = true;
            if let Ok(mut app) = close_app.lock() {
                if app.closing_requested {
                    return slint::CloseRequestResponse::KeepWindowShown;
                }
                app.controller.autosave_session();
                // "Keep application running in the system tray": the Slint
                // port has no tray icon, so honour the setting by minimizing
                // to the taskbar instead of hiding the last window (which
                // would end the event loop with no way back).
                if window.get_manage_close_to_tray() {
                    window.window().set_minimized(true);
                    return slint::CloseRequestResponse::KeepWindowShown;
                }
                if pages::reports::should_confirm_close(usize::from(app.controller.is_busy())) {
                    if window.get_show_confirm() {
                        // A confirmation (dedupe, clear, delayed start) is
                        // already active: never replace its prompt or resume
                        // action with the exit request.
                        should_close = false;
                    } else {
                        let (title, prompt) =
                            pages::reports::close_confirm_prompt(app.controller.ui_is_indonesian());
                        app.pending_resume = Some("exit-app".to_owned());
                        window.set_confirm_title(title.into());
                        window.set_confirm_prompt(prompt.into());
                        window.set_show_confirm(true);
                        should_close = false;
                    }
                }
                if should_close
                    && (app
                        .persistence
                        .as_ref()
                        .is_some_and(PersistenceWorker::is_busy)
                        || app.history_requests.is_clearing())
                {
                    begin_close(&mut app);
                    should_close = false;
                }
                if should_close {
                    // The event loop ends after this close; an OAuth helper
                    // waiting for input must not outlive the window.
                    pages::composer::stop_oauth_process(&mut app);
                }
            }
            if should_close {
                pages::run::autosave_full_session_sync(&window, &close_app);
                slint::CloseRequestResponse::HideWindow
            } else {
                slint::CloseRequestResponse::KeepWindowShown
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

    if let Some(name) = screen {
        if let Some((config_only, tab, preview_tab)) = composer_screen(name) {
            pages::composer::open_composer(&window, &app_arc, config_only);
            let props = window.global::<ComposerProps>();
            props.set_active_tab(tab);
            props.set_preview_tab(preview_tab);
            if name.starts_with("50_config_builder_preview") {
                props.set_changes_text(
                    "1 setting(s) will change when you save:\n\n•  → Extractor: {}".into(),
                );
            }
            if name.starts_with("66_config_builder_start_here_preview") {
                props.set_example_description("Stores original Ugoira frames and animation.json in ZIP while retaining downloaded frames. Does not encode video or require FFmpeg. Requires your Pixiv login.".into());
            }
        } else if let Some(number) = screen_number(name) {
            match number {
                1..=4 => window.set_active_page(i32::from(number - 1)),
                7 => window.set_show_help_center(true),
                8..=13 => {
                    if let Ok(mut app) = app_arc.lock() {
                        app.manage.active_tab = if number == 13 {
                            4
                        } else {
                            i32::from(number - 8)
                        };
                        push_manage(&window, &mut app);
                    }
                    window.set_show_manage(true);
                    if number == 13 {
                        window.set_manage_show_cache_menu(true);
                    }
                }
                14..=18 => {
                    window.set_feature_page(i32::from(number - 14));
                    window.set_show_feature_hub(true);
                }
                // Screens 5-6 are menu-only grabs: centre the matching
                // menu overlay in the window (see main.slint).
                5 => window.set_screen_queue_menu(true),
                6 => window.set_screen_context_menu(true),
                19..=33 => pages::tools::open_screen_dialog(&window, &app_arc, number),
                43 => {
                    if let Ok(mut app) = app_arc.lock() {
                        push_link_builder(&window, &mut app);
                    }
                    window.set_show_link_builder(true);
                }
                55..=65 => {
                    // The Site Studio shell reads the config path from
                    // ComposerProps (normally set when the composer
                    // opens); in --screen mode seed it from the window
                    // text so the header shows the detected path.
                    let props = window.global::<ComposerProps>();
                    props.set_config_path_text(window.get_config_path_text().to_string().into());
                    window.set_site_studio_screen(i32::from(number));
                }
                66 => {
                    pages::composer::open_composer(&window, &app_arc, true);
                    let props = window.global::<ComposerProps>();
                    props.set_active_tab(0);
                    props.set_preview_tab(0);
                }
                // Layout-harness screens for the interactive Site Studio
                // dialog: 67 = Website Settings with the "include" option
                // selected, 68 = Review, 69..75 = tabs 1-6 and 8. The tab
                // action is dispatched exactly like a user click so editors
                // are populated. Only reachable through --screen, never
                // from the normal UI.
                67..=75 => {
                    pages::composer::open_composer(&window, &app_arc, true);
                    let option =
                        std::env::var("GDL_STUDIO_OPTION").unwrap_or_else(|_| "include".to_owned());
                    if let Ok(mut app) = app_arc.lock() {
                        pages::composer::open_studio_for(&window, &mut app, Some("instagram"));
                        pages::composer::select_generated_option(&window, &mut app, &option);
                    }
                    let (tab, action) = match number {
                        68 => (7, "composer-studio-tab-review"),
                        69 => (1, "composer-studio-tab-postprocessor"),
                        70 => (2, "composer-studio-tab-paths"),
                        71 => (3, "composer-studio-tab-filter"),
                        72 => (4, "composer-studio-tab-value"),
                        73 => (5, "composer-studio-tab-reference"),
                        74 => (6, "composer-arch-load"),
                        75 => (8, "composer-adv-visibility"),
                        _ => (0, ""),
                    };
                    let props = window.global::<ComposerProps>();
                    props.set_studio_tab_index(tab);
                    if !action.is_empty() {
                        pages::composer::handle_composer_action(&window, &app_arc, action);
                    }
                    // Harness diagnostics: which detail control was built and
                    // which choices it exposes (kept out of normal launches).
                    let choice_model = props.get_studio_detail_choice_model();
                    let choices: Vec<String> = {
                        use slint::Model as _;
                        (0..choice_model.row_count())
                            .filter_map(|index| choice_model.row_data(index))
                            .map(|choice| choice.to_string())
                            .collect()
                    };
                    eprintln!(
                        "studio harness: option={} tab={} control={} choice-index={} choices={:?} title={}",
                        option,
                        tab,
                        props.get_studio_detail_control(),
                        props.get_studio_detail_choice_index(),
                        choices,
                        props.get_studio_detail_title()
                    );
                }
                _ => {}
            }
        } else {
            eprintln!("Unknown GdlScrape screen name: {name}");
        }
    }
    if let Some(path) = screenshot {
        return capture_screenshot(&window, path);
    }
    let result = window.run();
    drop(timer);
    result
}

/// Physical screenshot size. `GDL_SCREENSHOT_SIZE=WxH` is a LOGICAL size
/// (e.g. 1000x640 for the window minimum) converted with the window scale
/// factor; without it the parity capture keeps its fixed physical size.
fn screenshot_size(window: &AppWindow) -> slint::PhysicalSize {
    let parsed = std::env::var("GDL_SCREENSHOT_SIZE").ok().and_then(|value| {
        let (w, h) = value.split_once('x')?;
        Some((w.trim().parse::<f32>().ok()?, h.trim().parse::<f32>().ok()?))
    });
    match parsed {
        Some((w, h)) => {
            let scale = window.window().scale_factor();
            slint::PhysicalSize::new(
                (w * scale).round().max(1.0) as u32,
                (h * scale).round().max(1.0) as u32,
            )
        }
        None => slint::PhysicalSize::new(SCREEN_WIDTH, SCREEN_HEIGHT),
    }
}

/// Shows the window just long enough for layout and the startup worker
/// posts to settle, then renders the whole window into a pixel buffer with
/// Slint's own renderer.  Unlike `PrintWindow`, the result does not depend on
/// the window being visible, on-screen, or smaller than the display.
fn capture_screenshot(window: &AppWindow, path: &Path) -> Result<(), slint::PlatformError> {
    window
        .window()
        .set_size(slint::WindowSize::Physical(screenshot_size(window)));
    window.show()?;
    let weak = window.as_weak();
    let path = path.to_path_buf();
    slint::Timer::single_shot(Duration::from_millis(1500), move || {
        if let Some(window) = weak.upgrade() {
            match window.window().take_snapshot() {
                Ok(snapshot) => {
                    if let Err(error) = write_snapshot_png(&path, &snapshot) {
                        eprintln!("Unable to save screenshot: {error}");
                    }
                }
                Err(error) => eprintln!("Unable to take screenshot: {error}"),
            }
        }
        let _ = slint::quit_event_loop();
    });
    slint::run_event_loop()?;
    Ok(())
}

/// Writes an RGBA snapshot as an 8-bit PNG, creating parent directories.
fn write_snapshot_png(
    path: &Path,
    snapshot: &slint::SharedPixelBuffer<slint::Rgba8Pixel>,
) -> Result<(), String> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let file = std::fs::File::create(path).map_err(|error| error.to_string())?;
    let mut encoder = png::Encoder::new(
        std::io::BufWriter::new(file),
        snapshot.width(),
        snapshot.height(),
    );
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|error| error.to_string())?;
    let pixels: Vec<u8> = snapshot
        .as_slice()
        .iter()
        .flat_map(|pixel| [pixel.r, pixel.g, pixel.b, pixel.a])
        .collect();
    writer
        .write_image_data(&pixels)
        .map_err(|error| error.to_string())
}

fn screen_number(name: &str) -> Option<u8> {
    let number = name.get(..2)?.parse::<u8>().ok()?;
    let expected_prefix = format!("{number:02}_");
    // 67..75 are the interactive Site Studio layout-harness screens.
    (name.starts_with(&expected_prefix) && (1..=75).contains(&number)).then_some(number)
}

struct GuiRecoveryUi<'a> {
    window: &'a AppWindow,
    app: &'a mut App,
}

impl gdl_manage::RecoveryUi for GuiRecoveryUi<'_> {
    fn question(&mut self, title: &str, text: &str) -> Result<bool, String> {
        let answer = rfd::MessageDialog::new()
            .set_title(title)
            .set_description(text)
            .set_buttons(rfd::MessageButtons::YesNo)
            .show();
        Ok(answer == rfd::MessageDialogResult::Yes)
    }

    fn information(&mut self, title: &str, text: &str) {
        self.app.controller.append_log(&format!("[{title}] {text}"));
        self.window.set_message_title(title.into());
        self.window.set_message_text(text.into());
        self.window.set_show_message(true);
    }

    fn warning(&mut self, title: &str, text: &str) {
        self.app.controller.append_log(&format!("[{title}] {text}"));
        self.window.set_message_title(title.into());
        self.window.set_message_text(text.into());
        self.window.set_show_message(true);
    }

    fn set_queue_text(&mut self, text: &str) -> Result<(), String> {
        if !self.app.controller.replace_editor_text(text.to_owned()) {
            return Err("could not load the recovery queue".to_owned());
        }
        self.window.set_commands_text(text.into());
        self.app.models_dirty = true;
        Ok(())
    }

    fn start_download(&mut self) -> bool {
        self.app.sync_account_context();
        let started = self.app.controller.start_download_now();
        self.app.models_dirty = true;
        started
    }

    fn start_recovery(&mut self, run_ids: &[i64]) -> gdl_manage::recovery::RecoveryStart {
        use gdl_manage::recovery::RecoveryStart;
        if !self.start_download() {
            return RecoveryStart::Failed;
        }
        if self.app.controller.is_preparing_run() {
            self.app.recovery_pending = run_ids.to_vec();
            RecoveryStart::Pending
        } else if self.app.controller.current_run_id.is_some_and(|id| id > 0) {
            RecoveryStart::Started
        } else {
            RecoveryStart::Failed
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manage_page_actions_map_to_tools_and_system_pages() {
        // DashboardView page indices: 0..3 tabs, 4 Run, 5 Tools, 6 System.
        assert_eq!(dashboard_page_for_action("show-tools-page"), Some(5));
        assert_eq!(dashboard_page_for_action("show-system-page"), Some(6));
        assert_eq!(dashboard_page_for_action("feature-hub"), None);
        assert_eq!(dashboard_page_for_action("queue-copy-url"), None);
    }

    #[test]
    fn identifies_engine_flag_only_as_first_argument() {
        assert!(engine_mode(&["--gallery-dl".into(), "--version".into()]));
        assert!(!engine_mode(&["--version".into(), "--gallery-dl".into()]));
        assert!(!engine_mode(&[]));
    }

    #[test]
    fn engine_dispatch_falls_back_to_external_command_not_self_wrapper() {
        assert_eq!(external_gallery_dl_command_or(None), "gallery-dl");
        assert_eq!(
            external_gallery_dl_command_or(Some("C:/tools/gallery-dl.exe".to_owned())),
            "C:/tools/gallery-dl.exe"
        );
    }

    #[test]
    fn history_timestamp_is_local_time() {
        let expected =
            chrono::DateTime::<chrono::Utc>::from_timestamp(1_700_000_000, 0).map(|utc| {
                utc.with_timezone(&chrono::Local)
                    .format("%Y-%m-%d %H:%M:%S")
                    .to_string()
            });
        assert_eq!(
            format_utc_timestamp(1_700_000_000.0),
            expected.unwrap_or_default()
        );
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
    fn utc_timestamp_formats_known_epochs() {
        assert!(!format_utc_timestamp(0.0).is_empty());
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
    fn confirm_never_auto_yes_and_approval_is_one_shot() {
        let mut state = ConfirmState::new();
        // No approval armed: the request is queued and answered "no", so
        // the gated controller action aborts without running.
        assert!(!state.request("Clear", "Clear all URL/command input?"));
        assert_eq!(
            state.pending.front(),
            Some(&PendingConfirm {
                title: "Clear".to_owned(),
                prompt: "Clear all URL/command input?".to_owned(),
                resume_action: None,
            })
        );
        let _ = state.take_pending();
        // A second request remains queued while the first is in the popup.
        assert!(!state.request("Other", "second prompt"));
        assert_eq!(
            state.pending.front().map(|p| p.title.as_str()),
            Some("Other")
        );
        assert_eq!(state.pending.len(), 1);
        // Popup Cancel: request dropped, still no approval.
        state.cancel();
        assert_eq!(
            state.pending.front().map(|pending| pending.title.as_str()),
            Some("Other")
        );
        state.pending.clear();
        assert!(!state.request("Clear", "Clear all URL/command input?"));
        // Popup Confirm: exactly one subsequent request answers "yes".
        let _ = state.take_pending();
        state.approve();
        assert!(state.request("Clear", "Clear all URL/command input?"));
        assert!(!state.request("Clear", "Clear all URL/command input?"));
        // A leftover token is disarmed after the resumed action so it can
        // never approve a later, unrelated confirmation.
        state.cancel();
        state.approve();
        state.disarm();
        assert!(!state.request("Clear", "Clear all URL/command input?"));
    }

    #[test]
    fn every_slint_ui_action_has_a_rust_handler() {
        // Regression guard for dead buttons (e.g. "manage-app-refresh"
        // was emitted by manage.slint but never handled).
        // Static Qt-style replicas only reachable with the developer
        // --screen flag have no production handler by design.
        const SCREEN_MODE_ONLY: &[&str] = &[
            "queue-option-apply",
            "filter-build",
            "filter-copy",
            "filter-apply",
        ];
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut slint_text = String::new();
        for entry in std::fs::read_dir(manifest.join("ui")).expect("ui directory") {
            let path = entry.expect("ui entry").path();
            if path.extension().and_then(|ext| ext.to_str()) == Some("slint") {
                slint_text.push_str(&std::fs::read_to_string(&path).expect("slint file"));
            }
        }
        let mut rust_text = std::fs::read_to_string(manifest.join("src/app.rs")).expect("app.rs");
        for entry in std::fs::read_dir(manifest.join("src/pages")).expect("pages directory") {
            let path = entry.expect("pages entry").path();
            if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
                rust_text.push_str(&std::fs::read_to_string(&path).expect("page file"));
            }
        }
        let mut missing: Vec<String> = Vec::new();
        let needle = "ui-action(\"";
        let mut rest = slint_text.as_str();
        while let Some(start) = rest.find(needle) {
            rest = &rest[start + needle.len()..];
            let Some(end) = rest.find('"') else { break };
            let action = &rest[..end];
            rest = &rest[end..];
            if SCREEN_MODE_ONLY.contains(&action) {
                continue;
            }
            if !rust_text.contains(&format!("\"{action}\"")) {
                missing.push(action.to_owned());
            }
        }
        assert!(
            missing.is_empty(),
            "Slint actions without a Rust handler: {missing:?}"
        );
    }

    #[test]
    fn confirm_request_stamps_its_origin_context() {
        let mut state = ConfirmState::new();
        state.context = Some("clear-input".to_owned());
        assert!(!state.request("Clear", "Clear all URL/command input?"));
        // A request queued later (while a popup is open) keeps its own
        // origin - presenting the popup must never relabel it.
        state.context = Some(SCHEDULE_CONFIRM_CONTEXT.to_owned());
        assert!(!state.request("Target warning", "Some entries look risky"));
        state.context = None;
        assert_eq!(
            state
                .take_pending()
                .and_then(|pending| pending.resume_action)
                .as_deref(),
            Some("clear-input")
        );
        assert_eq!(
            state
                .take_pending()
                .and_then(|pending| pending.resume_action)
                .as_deref(),
            Some(SCHEDULE_CONFIRM_CONTEXT)
        );
    }

    #[test]
    fn gui_services_confirm_defers_to_modal_state() {
        let state = Arc::new(Mutex::new(ConfirmState::new()));
        let mut services = GuiServices {
            messages: Arc::new(Mutex::new(Vec::new())),
            persistence: Arc::new(Mutex::new(None)),
            confirm: Arc::clone(&state),
            account_context: Arc::new(Mutex::new(AccountConfigContext::default())),
            secret_vault: Arc::new(gdl_store::SecretVault::new(
                std::env::temp_dir().join("gdl-app-test-vault"),
            )),
        };
        // Regression: confirm() must not auto-yes any more.
        assert!(!services.confirm("Dedupe", "Remove duplicates?"));
        assert_eq!(services.prepare_active_account_config(None, true), Ok(None));
        lock(&services.account_context).active_account_profile_id = Some(7);
        assert!(services.prepare_active_account_config(None, true).is_err());
        // After the popup Confirm arms approval, the resumed action's
        // confirm() consumes it exactly once.
        lock(&state).approve();
        assert!(services.confirm("Dedupe", "Remove duplicates?"));
        assert!(!services.confirm("Dedupe", "Remove duplicates?"));
        // Cancel path: no approval remains, confirm() stays "no".
        lock(&state).cancel();
        assert!(!services.confirm("Dedupe", "Remove duplicates?"));
        lock(&state).pending.clear();
        // Scheduled-start warnings cannot be resumed faithfully (the
        // scheduled queue is restored before the popup could be answered),
        // so they are answered "no" without queueing a mislabelled popup.
        let pending_before = lock(&state).pending.clone();
        lock(&state).context = Some(SCHEDULE_CONFIRM_CONTEXT.to_owned());
        assert!(!services.confirm("Target warning", "Some entries look risky"));
        assert_eq!(lock(&state).pending, pending_before);
        lock(&state).context = None;
    }

    #[test]
    fn output_by_tag_and_archive_helpers_live_in_tools() {
        let plain = DownloadJob {
            raw: "https://example.com/a".to_owned(),
            is_command: false,
            url: "https://example.com/a".to_owned(),
            tag: "ArtistOne".to_owned(),
            ..DownloadJob::new("", false, "")
        };
        let untagged = DownloadJob::new("https://example.com/b", false, "https://example.com/b");
        let text = crate::pages::tools::output_by_tag_text(&[plain, untagged], "./downloads");
        assert_eq!(
            text,
            "# ArtistOne\ngallery-dl -d \"./downloads/ArtistOne\" https://example.com/a\n#\nhttps://example.com/b"
        );
        let snippet = crate::pages::tools::archive_path_snippet();
        assert!(snippet.contains("\"archive\""));
        assert!(snippet.contains("gallery-dl-archive.sqlite3"), "{snippet}");
        assert!(snippet.contains("journal_mode=WAL"), "{snippet}");
    }

    #[test]
    fn app_startup_migrates_python_jsonl_history() {
        let dir =
            std::env::temp_dir().join(format!("gdl-app-history-migration-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp directory");
        let store = FeatureStore::new(dir.join("library.sqlite3")).expect("feature store");
        let history = dir.join("job_history.jsonl");
        std::fs::write(
            &history,
            "{\"url\":\"https://example.com/a\",\"status\":\"done\"}\n",
        )
        .expect("legacy history");
        assert_eq!(
            migrate_legacy_history(&store, &history).expect("migration"),
            1
        );
        assert_eq!(store.list_history(10, "").expect("history rows").len(), 1);
        assert_eq!(SCHEDULE_POLL_INTERVAL, std::time::Duration::from_secs(30));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn account_secret_fields_are_masked_in_manage_ui() {
        // Password / API-secret / OAuth-response fields all bind the
        // shared account-password property and default to masked input
        // (the PySide6 pages mask them too, with an opt-in Show toggle).
        let source = include_str!("../ui/manage.slint");
        assert!(source.contains(
            "account-password; input-type: root.show-password ? InputType.text : InputType.password"
        ));
        assert!(source.contains(
            "account-password; input-type: root.show-api-secret ? InputType.text : InputType.password"
        ));
        assert!(source.contains("account-password; input-type: InputType.password"));
    }

    #[test]
    fn management_services_are_wired_into_startup_and_the_30_second_poll() {
        let source = include_str!("app.rs");
        assert!(source.contains("gdl_manage::offer_crash_recovery"));
        assert!(source.contains("worker.request(gdl_manage::scheduler::claim_next_schedule)"));
        assert!(source.contains(
            "SCHEDULE_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_secs(30)"
        ));
        assert!(source.contains("app.last_schedule_poll.elapsed() >= SCHEDULE_POLL_INTERVAL"));
    }

    #[test]
    fn history_writer_uses_the_result_job_metadata() {
        let dir =
            std::env::temp_dir().join(format!("gdl-app-history-snapshot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp directory");
        let store =
            Arc::new(FeatureStore::new(dir.join("library.sqlite3")).expect("feature store"));
        let job = DownloadJob {
            raw: "https://example.com/a".to_owned(),
            is_command: false,
            url: "https://example.com/a".to_owned(),
            service: "pixiv".to_owned(),
            ident: "12345".to_owned(),
            dest: String::new(),
            tag: String::new(),
            notes: String::new(),
            enabled: true,
        };
        let mut services = GuiServices {
            messages: Arc::new(Mutex::new(Vec::new())),
            persistence: Arc::new(Mutex::new(Some(
                PersistenceWorker::new(Arc::clone(&store)).expect("database worker"),
            ))),
            confirm: Arc::new(Mutex::new(ConfirmState::new())),
            account_context: Arc::new(Mutex::new(AccountConfigContext::default())),
            secret_vault: Arc::new(gdl_store::SecretVault::new(dir.join("vault.json"))),
        };
        services
            .write_history(&job, &JobResult::new(0, "done"))
            .expect("history write");
        let rows = lock(&services.persistence)
            .as_ref()
            .expect("database worker")
            .request(|store| store.list_history(10, ""))
            .expect("history request")
            .recv_timeout(Duration::from_secs(5))
            .expect("history response")
            .expect("history rows");
        assert_eq!(rows[0]["service"], "pixiv");
        assert_eq!(rows[0]["item_id"], "12345");
        assert_eq!(rows[0]["url"], "https://example.com/a");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_screenshot_argument_independently_of_screen() {
        assert_eq!(requested_screenshot(&[]), Ok(None));
        assert_eq!(
            requested_screenshot(&[
                "--screen".into(),
                "01_main_transfer".into(),
                "--screenshot".into(),
                "out.png".into(),
            ]),
            Ok(Some(PathBuf::from("out.png")))
        );
        assert!(requested_screenshot(&["--screenshot".into()]).is_err());
        assert!(requested_screenshot(&["--screenshot".into(), "--screen".into()]).is_err());
        // `--screen` parsing is unchanged by the new option.
        assert_eq!(
            requested_screen(&["--screenshot".into(), "out.png".into()]),
            Ok(None)
        );
    }

    #[test]
    fn snapshot_png_has_the_snapshot_dimensions() {
        let mut buffer = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(2, 1);
        let pixels = buffer.make_mut_slice();
        pixels[0] = slint::Rgba8Pixel::new(255, 0, 0, 255);
        pixels[1] = slint::Rgba8Pixel::new(0, 128, 255, 255);
        let dir = std::env::temp_dir().join(format!("gdl-app-snapshot-{}", std::process::id()));
        let path = dir.join("nested").join("snapshot.png");
        write_snapshot_png(&path, &buffer).expect("snapshot written");
        let bytes = std::fs::read(&path).expect("snapshot read");
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
        let width = u32::from_be_bytes(bytes[16..20].try_into().expect("width bytes"));
        let height = u32::from_be_bytes(bytes[20..24].try_into().expect("height bytes"));
        assert_eq!((width, height), (2, 1));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
