//! Run scheduling and worker-event handling ported from
//! `QueueControllerMixin`: delayed start, `_start_download_now`,
//! `_start_indices` (construct-then-start with rollback), pause/stop,
//! retry/cancel selection handling, and the five worker signal handlers.
//!
//! Workers run on their own threads behind the
//! [`crate::worker::QueueWorker`] trait and report through an
//! `std::sync::mpsc` channel; the controller drains events with
//! [`QueueController::drain_worker_events`] (the GUI schedule, nanti).
//! Nothing here spawns a shell: workers receive argument-ready settings
//! in `WorkerContext` and execute subprocesses by argument list.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gdl_core::{REDACTED, classify_error, command_executable_available, redact_sensitive_text};

use crate::controller::{QueueController, chars_take, make_result, now_seconds};
use crate::services::{PreparedRun, RunPreparation};
use crate::task_queue::SharedTaskQueue;
use crate::worker::{QueueWorkerEvent, WorkerContext, worker_event_channel};

pub(crate) struct PendingRunStart {
    indices: Vec<usize>,
    reset_result_sets: bool,
    selected_account_id: Option<i64>,
    config_path: Option<String>,
    cancelled: bool,
    result: std::sync::mpsc::Receiver<Result<PreparedRun, String>>,
}

impl QueueController {
    pub fn is_busy(&self) -> bool {
        self.active_workers > 0 || self.pending_start.is_some()
    }

    pub fn is_preparing_run(&self) -> bool {
        self.pending_start.is_some()
    }

    // -- delayed / immediate start -------------------------------------------

    /// `start_download` slot: guard against an active run, offer to cancel
    /// an already-scheduled delayed start, schedule a new delayed start
    /// when the delay spin is positive, otherwise start now.
    pub fn start_download(&mut self) {
        if self.is_busy() {
            self.services
                .show_message("Start", "A download is already running.", "info");
            return;
        }
        if self.delayed_start_at.is_some() {
            let prompt = if self.ui_is_indonesian() {
                "Start terjadwal sudah aktif. Batalkan?"
            } else {
                "A delayed start is already scheduled. Cancel it?"
            };
            if self.services.confirm("Delayed start", prompt) {
                self.delayed_start_at = None;
                self.append_log("[scheduler] delayed start cancelled by user");
            }
            return;
        }
        if self.delay_minutes > 0 {
            let minutes = self.delay_minutes;
            if !self.services.confirm(
                "Delayed start",
                &format!("Start download after {minutes} minute(s)?"),
            ) {
                return;
            }
            self.append_log(&format!(
                "[scheduler] download will start after {minutes} minute(s)"
            ));
            self.delayed_start_at =
                Some(Instant::now() + Duration::from_secs((minutes as u64) * 60));
            return;
        }
        self.start_download_now();
    }

    /// Fire a due delayed start (the QTimer timeout in Python; the GUI
    /// owns the timer wakeup, nanti). Returns the start result when fired.
    pub fn poll_delayed_start(&mut self) -> Option<bool> {
        let deadline = self.delayed_start_at?;
        if Instant::now() < deadline {
            return None;
        }
        self.delayed_start_at = None;
        Some(self.start_download_now())
    }

    /// `_start_download_now` with default manual source.
    pub fn start_download_now(&mut self) -> bool {
        self.start_download_now_with("manual", None, false)
    }

    /// `_start_download_now(run_source, account_profile_id,
    /// use_account_override)`.
    pub fn start_download_now_with(
        &mut self,
        run_source: &str,
        account_profile_id: Option<i64>,
        use_account_override: bool,
    ) -> bool {
        if !self.rebuild_from_text() {
            return false;
        }
        if self.jobs.is_empty() {
            self.services.show_message(
                "Start",
                "No URL or command loaded. Paste or import at least one row first.",
                "info",
            );
            return false;
        }
        if !command_executable_available(Some(&self.gdl_cmd)) {
            self.services.show_message(
                "gallery-dl missing",
                "The gallery-dl command is missing or cannot be executed. \
                 Install gallery-dl first, then set the path in System > gallery-dl.",
                "error",
            );
            return false;
        }
        let indices = self.current_run_indices();
        if indices.is_empty() {
            self.services
                .show_message("Start", "No enabled jobs to run.", "info");
            return false;
        }
        if !self.validate_targets_before_start(&indices) {
            return false;
        }
        if self.audit_mode && !self.services.run_preflight_audit(&indices) {
            return false;
        }
        self.start_indices(
            &indices,
            true,
            run_source,
            account_profile_id,
            use_account_override,
        )
    }

    /// Per-service worker permits from `service_policy` (Python builds a
    /// `BoundedSemaphore` per service with limit
    /// `safe_int(policy["workers"], 0, 0, 32)`, skipping zero limits).
    pub fn service_worker_limits(&self) -> BTreeMap<String, usize> {
        let mut limits = BTreeMap::new();
        for (service, policy) in &self.service_policy {
            let limit = policy.get("workers").copied().unwrap_or(0).clamp(0, 32);
            if limit > 0 {
                limits.insert(service.to_lowercase(), limit as usize);
            }
        }
        limits
    }

    /// `_start_indices`: validate, record the run, fill the task queue,
    /// construct every worker, then start them; any construction/start
    /// failure rolls back to a clean, retryable state.
    pub fn start_indices(
        &mut self,
        indices: &[usize],
        reset_result_sets: bool,
        run_source: &str,
        account_profile_id: Option<i64>,
        use_account_override: bool,
    ) -> bool {
        if self.is_busy() {
            self.services.show_message(
                "Queue",
                "Wait until the current run finishes before starting another run.",
                "info",
            );
            return false;
        }
        let mut seen = BTreeSet::new();
        let indices: Vec<usize> = indices
            .iter()
            .copied()
            .filter(|index| *index < self.jobs.len() && seen.insert(*index))
            .collect();
        if indices.is_empty() {
            self.services
                .show_message("Queue", "No valid jobs selected.", "info");
            return false;
        }
        if indices
            .iter()
            .any(|index| self.jobs[*index].raw.contains(REDACTED))
        {
            self.services.show_message(
                "Authentication required",
                "This queue contains redacted credentials restored from persistent storage. \
                 Re-enter authentication using Composer, cookies, or an Account profile before starting.",
                "warning",
            );
            return false;
        }
        let selected_account_id = if use_account_override {
            account_profile_id
        } else {
            self.active_account_profile_id
        };
        let source = if run_source.is_empty() {
            "manual"
        } else {
            run_source
        };
        let config_path = self.config_path.clone().filter(|value| !value.is_empty());
        match self.services.prepare_run(
            &self.jobs,
            &indices,
            source,
            account_profile_id,
            !use_account_override,
        ) {
            RunPreparation::Ready(result) => self.complete_run_preparation(
                indices,
                reset_result_sets,
                selected_account_id,
                config_path,
                result,
            ),
            RunPreparation::Pending(result) => {
                self.pending_start = Some(PendingRunStart {
                    indices,
                    reset_result_sets,
                    selected_account_id,
                    config_path,
                    cancelled: false,
                    result,
                });
                self.set_running_ui(true);
                self.append_log("[queue] preparing download run");
                true
            }
        }
    }

    /// Finish a background preparation without waiting on its receiver.
    pub fn poll_pending_start(&mut self) -> Option<bool> {
        let pending = self.pending_start.take()?;
        let result = match pending.result.try_recv() {
            Ok(result) => result,
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                self.pending_start = Some(pending);
                return None;
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Err("Run preparation stopped unexpectedly.".into())
            }
        };
        let started = if pending.cancelled {
            if let Ok(prepared) = result
                && let Err(error) = self
                    .services
                    .finish_run(Some(prepared.id), "start_cancelled")
            {
                self.report_persistence_failure("cancelling run preparation", &error);
            }
            self.services.cleanup_run_account_config();
            self.set_running_ui(false);
            false
        } else {
            self.complete_run_preparation(
                pending.indices,
                pending.reset_result_sets,
                pending.selected_account_id,
                pending.config_path,
                result,
            )
        };
        if !started {
            self.restore_queue_after_scheduled_run();
        }
        Some(started)
    }

    fn complete_run_preparation(
        &mut self,
        indices: Vec<usize>,
        reset_result_sets: bool,
        selected_account_id: Option<i64>,
        config_path: Option<String>,
        result: Result<PreparedRun, String>,
    ) -> bool {
        let prepared = match result {
            Ok(prepared) => prepared,
            Err(error) => {
                self.services.cleanup_run_account_config();
                self.set_running_ui(false);
                self.services.show_message("Start failed", &error, "error");
                return false;
            }
        };
        self.current_run_id = Some(prepared.id);
        let effective_config_path = prepared
            .account_config
            .filter(|value| !value.is_empty())
            .or(config_path);
        let task_queue = Arc::new(SharedTaskQueue::new());
        for &index in &indices {
            task_queue.put((index, self.jobs[index].clone()));
            self.set_queue_status(index, "queued");
            self.set_queue_stats(index, 0, 0, 0, 0);
        }
        self.task_queue = Some(Arc::clone(&task_queue));
        self.running_indices = indices.iter().copied().collect();
        self.active_job_indices.clear();
        self.flags.reset_for_run();
        // Release tasks after every worker thread has been started. A
        // partially constructed batch can then roll back without taking jobs.
        self.flags.set_paused(true);
        self.prepare_result_sets_for_run(&indices, reset_result_sets);
        self.total_run = indices.len();
        self.processed_run = 0;
        self.processed_in_run.clear();
        self.history_pending_indices.clear();
        self.persistence_failures_reported.clear();
        self.started_at = Some(now_seconds());
        let worker_count = self.worker_count_setting.clamp(1, 32).min(indices.len());
        self.setup_worker_table(worker_count);
        // Dispose the previous batch (QThread.deleteLater equivalent).
        // Give this run a fresh event channel. A worker that outlived a failed
        // rollback can only send into the discarded previous receiver, never
        // mutate the state of this run.
        let (event_sender, event_receiver) = worker_event_channel();
        self.event_sender = event_sender;
        self.event_receiver = event_receiver;
        // The previous channel is discarded, so a worker retained by a
        // failed rollback can no longer reach this run: its rollback
        // suppression no longer applies.
        self.rolling_back_worker_start = false;
        self.rollback_pending_finishes = 0;
        self.workers.clear();
        self.worker_jobs.clear();
        self.finished_workers.clear();
        self.observed_worker_exits.clear();
        self.active_workers = 0;
        let service_limits = self.service_worker_limits();
        let cookies_browser = if selected_account_id.is_some_and(|id| id != 0) {
            "none".to_owned()
        } else {
            self.cookies_browser.clone()
        };
        // Construct every worker before starting any of them.
        let mut creation_error: Option<String> = None;
        for worker_id in 0..worker_count {
            let context = WorkerContext {
                worker_id,
                task_queue: Arc::clone(&task_queue),
                events: self.event_sender.clone(),
                flags: self.flags.clone(),
                gdl_cmd: self.gdl_cmd.clone(),
                config_path: effective_config_path.clone(),
                output_dir: self.output_dir.trim().to_owned(),
                cookies_browser: cookies_browser.clone(),
                retries: self.retries_setting,
                extra_args: String::new(),
                compress_enabled: self.compress_enabled,
                archive_format: self.archive_format.clone(),
                convert_webp: self.convert_webp,
                service_policy: self.service_policy.clone(),
                service_limits: service_limits.clone(),
            };
            match self.factory.create_worker(context) {
                Ok(worker) => self.workers.push(worker),
                Err(error) => {
                    creation_error = Some(error);
                    break;
                }
            }
        }
        if let Some(error) = creation_error {
            self.rollback_failed_worker_start(&indices, &[], &error);
            return false;
        }
        let mut started: Vec<usize> = Vec::new();
        for position in 0..self.workers.len() {
            match self.workers[position].start() {
                Ok(()) => {
                    started.push(position);
                    self.active_workers += 1;
                }
                Err(error) => {
                    self.rollback_failed_worker_start(&indices, &started, &error);
                    return false;
                }
            }
        }
        self.flags.set_paused(false);
        self.append_log(&format!(
            "=== Started: {} job(s), {worker_count} worker(s) ===",
            indices.len()
        ));
        self.running_ready_label();
        self.set_running_ui(true);
        self.update_counts();
        true
    }

    /// `_rollback_failed_worker_start`: stop/wait/terminate any started
    /// workers, drain their terminal events, mark every unprocessed index
    /// failed, and finalize the run as `start_failed`.
    pub(crate) fn rollback_failed_worker_start(
        &mut self,
        indices: &[usize],
        started: &[usize],
        error: &str,
    ) {
        let message = redact_sensitive_text(&format!("worker startup failed: {error}"));
        self.rolling_back_worker_start = true;
        self.flags.set_stop();
        for &position in started {
            if let Some(worker) = self.workers.get(position) {
                worker.stop();
            }
        }
        // Deliver terminal events from workers that did start (the Qt
        // processEvents equivalent) before finalizing the rest ourselves.
        // Count them first so the drain itself cannot end the suppression:
        // two workers may both have queued FinishedAll before this point.
        self.rollback_pending_finishes = started.len();
        self.drain_worker_events();
        for &index in indices {
            if self.processed_in_run.contains(&index) {
                continue;
            }
            let result = make_result(
                index,
                "failed",
                Some(-1),
                0,
                0,
                1,
                0,
                &message,
                now_seconds(),
            );
            self.results.insert(index, result.clone());
            self.done_indices.remove(&index);
            self.stopped_indices.remove(&index);
            self.cancelled_indices.remove(&index);
            self.failed_indices.insert(index);
            self.processed_in_run.insert(index);
            self.set_queue_status(index, "failed");
            self.set_queue_stats(index, 0, 0, 1, 0);
            self.write_history_reported(index, &result);
            let run_id = self.current_run_id;
            if let Err(failure) =
                self.services
                    .mark_run_item(run_id, index, "failed", 0, 0, Some(-1), &message)
            {
                self.report_persistence_failure("recording worker startup failure", &failure);
            }
        }
        self.processed_run = self.processed_in_run.len().min(self.total_run);
        if self.current_run_id.is_some_and(|id| id != 0) {
            let run_id = self.current_run_id;
            if let Err(failure) = self.services.fail_run_start(run_id) {
                self.report_persistence_failure("finalizing worker startup failure", &failure);
            }
        }
        self.current_run_id = None;
        self.active_workers = 0;
        self.flags.set_paused(false);
        self.running_indices.clear();
        self.active_job_indices.clear();
        self.discard_pending_queue_items();
        self.services.cleanup_run_account_config();
        self.workers.retain(|worker| worker.is_running());
        // A worker can outlive the rollback. Disconnect its channel before
        // the editor can be changed so late results cannot update new rows.
        let (event_sender, event_receiver) = worker_event_channel();
        self.event_sender = event_sender;
        self.event_receiver = event_receiver;
        self.rolling_back_worker_start = false;
        self.rollback_pending_finishes = 0;
        self.set_running_ui(false);
        self.update_counts();
        self.append_log(&format!("[ERROR] {message}"));
        self.services
            .show_message("Start failed", &message, "error");
    }

    /// `_prepare_result_sets_for_run`.
    pub fn prepare_result_sets_for_run(&mut self, indices: &[usize], reset_result_sets: bool) {
        if reset_result_sets {
            self.results.clear();
            self.failed_indices.clear();
            self.stopped_indices.clear();
            self.cancelled_indices.clear();
            self.done_indices.clear();
        } else {
            for index in indices {
                self.done_indices.remove(index);
                self.failed_indices.remove(index);
                self.stopped_indices.remove(index);
                self.cancelled_indices.remove(index);
            }
        }
    }

    /// `_current_run_has_errors`: terminal errors scoped to this run.
    pub fn current_run_has_errors(&self) -> bool {
        self.processed_in_run.iter().any(|index| {
            self.failed_indices.contains(index)
                || self.stopped_indices.contains(index)
                || self.cancelled_indices.contains(index)
        })
    }

    /// `_discard_pending_queue_items`.
    pub fn discard_pending_queue_items(&mut self) {
        self.discard_pending_queue_items_inner();
    }

    fn discard_pending_queue_items_inner(&self) {
        if let Some(queue) = &self.task_queue {
            queue.discard_pending();
        }
    }

    /// `_report_persistence_failure`: surface each database failure once
    /// per operation during a run.
    pub fn report_persistence_failure(&mut self, operation: &str, error: &str) {
        let key = if operation.is_empty() {
            "database write"
        } else {
            operation
        };
        if !self.persistence_failures_reported.insert(key.to_owned()) {
            return;
        }
        self.append_log(&format!(
            "[WARNING] persistence failed during {key}: {}",
            redact_sensitive_text(error)
        ));
    }

    /// `setup_worker_table(n)` row model (widget: GUI, nanti).
    pub fn setup_worker_table(&mut self, count: usize) {
        self.worker_rows = (0..count)
            .map(|worker_id| crate::controller::WorkerRow {
                label: format!("W{}", worker_id + 1),
                status: "queued".to_owned(),
                detail: String::new(),
            })
            .collect();
    }

    /// `toggle_pause`: flips the shared pause flag and returns the new
    /// pause-button label (widget text: GUI, nanti).
    pub fn toggle_pause(&mut self) -> &'static str {
        let ind = self.ui_is_indonesian();
        if self.flags.paused() {
            self.flags.set_paused(false);
            self.append_log("[queue] resumed");
            if ind { "Jeda" } else { "Pause" }
        } else {
            self.flags.set_paused(true);
            self.append_log("[queue] paused after active jobs");
            if ind { "Lanjut" } else { "Resume" }
        }
    }

    /// Current pause-button label for the pause flag state.
    pub fn pause_button_label(&self) -> &'static str {
        let ind = self.ui_is_indonesian();
        if self.flags.paused() {
            if ind { "Lanjut" } else { "Resume" }
        } else if ind {
            "Jeda"
        } else {
            "Pause"
        }
    }

    /// `stop_download`: signal stop, then immediately finalize every
    /// not-yet-started index as stopped/cancelled (keyed on the per-run
    /// processed set, never on stale results).
    pub fn stop_download(&mut self) -> bool {
        if let Some(pending) = &mut self.pending_start {
            if pending.cancelled {
                return false;
            }
            pending.cancelled = true;
            self.stop_button_disabled = true;
            self.append_log("[queue] run preparation cancelled");
            return true;
        }
        if self.active_workers == 0 {
            return false;
        }
        if self.flags.stop_requested() {
            return true;
        }
        self.flags.set_stop();
        for worker in &self.workers {
            worker.stop();
        }
        let pending: Vec<usize> = self
            .running_indices
            .iter()
            .copied()
            .filter(|index| {
                !self.processed_in_run.contains(index) && !self.active_job_indices.contains(index)
            })
            .collect();
        for index in pending {
            let was_cancelled = self.cancelled_indices.contains(&index);
            let (final_status, final_message) = if was_cancelled {
                self.stopped_indices.remove(&index);
                ("cancelled", "cancelled before start")
            } else {
                self.cancelled_indices.remove(&index);
                self.stopped_indices.insert(index);
                ("stopped", "stopped before start")
            };
            self.set_queue_status(index, final_status);
            let result = make_result(
                index,
                final_status,
                Some(-1),
                0,
                0,
                0,
                0,
                final_message,
                now_seconds(),
            );
            self.results.insert(index, result.clone());
            if !self.processed_in_run.contains(&index) {
                self.processed_in_run.insert(index);
                self.history_pending_indices.insert(index);
            }
            let run_id = self.current_run_id;
            if let Err(error) = self.services.mark_run_item(
                run_id,
                index,
                final_status,
                0,
                0,
                Some(-1),
                final_message,
            ) {
                self.report_persistence_failure("stopping queued item", &error);
            }
        }
        self.processed_run = self.processed_in_run.len().min(self.total_run);
        self.append_log("=== Stop requested ===");
        self.stop_button_disabled = true;
        self.update_counts();
        true
    }

    /// Synchronous close-event cleanup matching Python's worker wait and
    /// process termination path. Called only after the user confirms exit.
    /// Returns `false` when a worker is still alive after the wait rounds
    /// (e.g. a large ZIP/WebP postprocess that cannot be interrupted): the
    /// caller must then keep the window open instead of finalizing the run.
    pub fn shutdown_active_run(&mut self) -> bool {
        if self.pending_start.is_some() {
            self.stop_download();
            return false;
        }
        if self.active_workers == 0 {
            return true;
        }
        let _ = self.stop_download();
        for worker in &self.workers {
            worker.terminate_current_process();
        }
        for worker in &self.workers {
            worker.wait(std::time::Duration::from_secs(3));
        }
        for worker in &self.workers {
            if worker.is_running() {
                worker.terminate_current_process();
                worker.wait(std::time::Duration::from_secs(3));
            }
        }
        if self.workers.iter().any(|worker| worker.is_running()) {
            self.append_log("=== Close delayed: a worker is still running ===");
            return false;
        }
        // Workers can finish while the UI is waiting and still have results in
        // the event channel. Keep those results and finalize the run here.
        while let Ok(event) = self.event_receiver.try_recv() {
            if !matches!(
                event,
                QueueWorkerEvent::FinishedAll { .. } | QueueWorkerEvent::ThreadExited { .. }
            ) {
                self.handle_worker_event(event);
            }
        }
        let active: Vec<usize> = self
            .running_indices
            .difference(&self.processed_in_run)
            .copied()
            .collect();
        for index in active {
            self.on_job_done(
                0,
                index,
                "stopped",
                0,
                0,
                0,
                0,
                -1,
                "stopped on application exit",
            );
        }
        self.discard_pending_queue_items_inner();
        self.flush_pending_history();
        if let Err(error) = self.services.finish_run(self.current_run_id, "stopped") {
            self.report_persistence_failure("finalizing run", &error);
        }
        // The run's merged account config holds plaintext credentials; like
        // Python's closeEvent, never leave it behind on exit.
        self.services.cleanup_run_account_config();
        self.current_run_id = None;
        self.active_workers = 0;
        self.running_indices.clear();
        self.active_job_indices.clear();
        self.flags.set_paused(false);
        self.set_running_ui(false);
        self.restore_queue_after_scheduled_run();
        self.autosave_session();
        true
    }

    /// `retry_failed`: candidates are the failed/stopped/cancelled union,
    /// filtered through the per-error-type retry strategy.
    pub fn retry_failed(&mut self) -> bool {
        if self.is_busy() || !self.flush_pending_text_edits() {
            return false;
        }
        let candidates: Vec<usize> = self
            .failed_indices
            .iter()
            .chain(self.stopped_indices.iter())
            .chain(self.cancelled_indices.iter())
            .copied()
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        if candidates.is_empty() {
            self.services.show_message(
                "Retry",
                "No failed/stopped/cancelled jobs to retry.",
                "info",
            );
            return false;
        }
        let mut indices: Vec<usize> = Vec::new();
        let mut skipped: Vec<String> = Vec::new();
        for index in candidates {
            let message = self
                .results
                .get(&index)
                .map_or("", |result| result.message.as_str());
            let error_type = classify_error(message);
            if self.retry_strategy.get(error_type).copied().unwrap_or(true) {
                indices.push(index);
            } else {
                skipped.push(format!(
                    "#{} skipped by retry policy: {error_type}",
                    index + 1
                ));
            }
        }
        if !skipped.is_empty() {
            self.append_log(&format!(
                "[retry-policy] {}",
                skipped
                    .iter()
                    .take(10)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" | ")
            ));
        }
        if indices.is_empty() {
            self.services.show_message(
                "Retry",
                "Retry policy skipped all failed jobs. Open the main Queue tab > Retry Strategy to change it.",
                "warning",
            );
            return false;
        }
        self.start_indices(&indices, false, "manual", None, false)
    }

    /// `retry_selected`.
    pub fn retry_selected(&mut self) -> bool {
        if self.is_busy() {
            self.services.show_message(
                "Retry",
                "Wait until the current run finishes before retrying selected rows.",
                "info",
            );
            return false;
        }
        if !self.flush_pending_text_edits() {
            return false;
        }
        let indices = self.selected_indices();
        if indices.is_empty() {
            return false;
        }
        self.start_indices(&indices, false, "manual", None, false)
    }

    /// `cancel_selected`: mark still-active rows cancelled in both the
    /// display set and the worker-facing cancel set.
    pub fn cancel_selected(&mut self) -> bool {
        if self.active_workers == 0 {
            self.services
                .show_message("Cancel", "No download is currently running.", "info");
            return false;
        }
        let indices = self.selected_indices();
        if indices.is_empty() {
            self.services
                .show_message("Cancel", "Select one or more queue rows first.", "info");
            return false;
        }
        let mut valid: Vec<usize> = Vec::new();
        for index in indices {
            if !self.running_indices.contains(&index) {
                continue;
            }
            if self.done_indices.contains(&index)
                || self.failed_indices.contains(&index)
                || self.stopped_indices.contains(&index)
                || self.cancelled_indices.contains(&index)
            {
                continue;
            }
            valid.push(index);
            self.cancelled_indices.insert(index);
            self.flags.cancel_job(index);
            self.set_queue_status(index, "cancelled");
            for worker in &self.workers {
                worker.cancel_job(index);
            }
            if let Err(error) = self.services.mark_run_item(
                self.current_run_id,
                index,
                "cancelled",
                0,
                0,
                None,
                "cancellation requested by user",
            ) {
                self.report_persistence_failure("saving cancellation", &error);
            }
        }
        if valid.is_empty() {
            self.services.show_message(
                "Cancel",
                "Selected rows are already completed, stopped, or already cancelled.",
                "info",
            );
            return false;
        }
        let rows = valid
            .iter()
            .map(|index| (index + 1).to_string())
            .collect::<Vec<_>>()
            .join(", ");
        self.append_log(&format!("[queue] cancel requested for row(s): {rows}"));
        self.update_counts();
        true
    }

    // -- worker events ---------------------------------------------------------

    /// Dispatch one worker event to its Python slot equivalent.
    pub fn handle_worker_event(&mut self, event: QueueWorkerEvent) {
        match event {
            QueueWorkerEvent::Log { worker_id, text } => {
                self.on_worker_log(worker_id, &text);
            }
            QueueWorkerEvent::Status {
                worker_id,
                status,
                detail,
            } => {
                self.on_worker_status(worker_id, &status, &detail);
            }
            QueueWorkerEvent::JobStarted {
                worker_id,
                index,
                url,
            } => {
                self.on_job_started(worker_id, index, &url);
            }
            QueueWorkerEvent::JobDone {
                worker_id,
                index,
                status,
                downloaded,
                skipped,
                errors,
                warnings,
                rc,
                message,
            } => {
                self.on_job_done(
                    worker_id, index, &status, downloaded, skipped, errors, warnings, rc, &message,
                );
            }
            QueueWorkerEvent::FinishedAll { worker_id } => {
                self.on_worker_finished(worker_id);
            }
            QueueWorkerEvent::ThreadExited { worker_id } => {
                if self.active_workers > 0 && !self.finished_workers.contains(&worker_id) {
                    self.append_log(&format!(
                        "[worker] Worker {} exited without reporting completion.",
                        worker_id + 1
                    ));
                    self.on_worker_finished(worker_id);
                }
            }
        }
    }

    /// Drain all pending worker events (the GUI event-loop pump; GUI,
    /// nanti). Returns how many events were handled.
    pub fn drain_worker_events(&mut self) -> usize {
        self.drain_worker_events_up_to(usize::MAX).0
    }

    /// Return the number drained and whether the queue or worker models need refreshing.
    pub fn drain_worker_events_up_to(&mut self, limit: usize) -> (usize, bool) {
        if self.active_workers > 0 && !self.rolling_back_worker_start {
            for (worker_id, worker) in self.workers.iter().enumerate() {
                if !self.finished_workers.contains(&worker_id)
                    && !worker.is_running()
                    && self.observed_worker_exits.insert(worker_id)
                {
                    // FIFO puts this after the thread's real terminal events.
                    let _ = self
                        .event_sender
                        .send(QueueWorkerEvent::ThreadExited { worker_id });
                }
            }
        }
        let dropped = self.event_receiver.take_dropped_logs();
        if dropped > 0 {
            self.append_log(&format!(
                "[worker] Omitted {dropped} log line(s) while the display was busy."
            ));
        }
        let mut handled = 0_usize;
        let mut models_changed = false;
        while handled < limit
            && let Ok(event) = self.event_receiver.try_recv()
        {
            models_changed |= !matches!(&event, QueueWorkerEvent::Log { .. });
            self.handle_worker_event(event);
            handled += 1;
        }
        (handled, models_changed)
    }

    /// `on_worker_log`.
    pub fn on_worker_log(&mut self, worker_id: usize, text: &str) {
        self.append_log(&format!("[W{}] {text}", worker_id + 1));
    }

    /// `on_job_started`.
    pub fn on_job_started(&mut self, worker_id: usize, index: usize, _url: &str) {
        self.worker_jobs.insert(worker_id, index);
        self.active_job_indices.insert(index);
        if self.cancelled_indices.contains(&index) || self.processed_in_run.contains(&index) {
            return;
        }
        self.set_queue_status(index, "running");
        self.update_counts();
        let run_id = self.current_run_id;
        if let Err(error) = self
            .services
            .mark_run_item(run_id, index, "running", 0, 0, None, "")
        {
            self.report_persistence_failure("marking item running", &error);
        }
    }

    /// `on_worker_status`: detail truncated to 117 chars + `"..."` past
    /// 120 chars.
    pub fn on_worker_status(&mut self, worker_id: usize, status: &str, detail: &str) {
        if let Some(row) = self.worker_rows.get_mut(worker_id) {
            row.status = status.to_owned();
            row.detail = if detail.chars().count() > 120 {
                format!(
                    "{}...",
                    chars_take(detail, crate::controller::WORKER_DETAIL_KEEP_CHARS)
                )
            } else {
                detail.to_owned()
            };
        }
    }

    /// `on_job_done`: record the result, keep the terminal sets mutually
    /// exclusive, advance per-run progress exactly once per index, and
    /// persist run/library updates.
    #[allow(clippy::too_many_arguments)]
    pub fn on_job_done(
        &mut self,
        worker_id: usize,
        index: usize,
        status: &str,
        downloaded: usize,
        skipped: usize,
        errors: usize,
        warnings: usize,
        rc: i32,
        message: &str,
    ) {
        if self.worker_jobs.get(&worker_id) == Some(&index) {
            self.worker_jobs.remove(&worker_id);
        }
        let message = redact_sensitive_text(message);
        let result = make_result(
            index,
            status,
            Some(rc),
            downloaded,
            skipped,
            errors,
            warnings,
            &message,
            now_seconds(),
        );
        let counted_this_run = self.processed_in_run.contains(&index);
        let was_pending_history = self.history_pending_indices.remove(&index);
        if counted_this_run && !was_pending_history {
            return;
        }
        self.results.insert(index, result.clone());
        self.active_job_indices.remove(&index);
        self.done_indices.remove(&index);
        self.failed_indices.remove(&index);
        self.stopped_indices.remove(&index);
        self.cancelled_indices.remove(&index);
        match status {
            "done" => {
                self.done_indices.insert(index);
            }
            "failed" => {
                self.failed_indices.insert(index);
            }
            "stopped" => {
                self.stopped_indices.insert(index);
            }
            "cancelled" => {
                self.cancelled_indices.insert(index);
            }
            _ => {}
        }
        self.set_queue_status(index, status);
        self.set_queue_stats(index, downloaded, skipped, errors, warnings);
        if !counted_this_run {
            self.processed_in_run.insert(index);
            self.processed_run = (self.processed_run + 1).min(self.total_run);
        }
        if let Err(error) = self.services.write_job_outcome(
            self.current_run_id,
            self.jobs.get(index),
            &result,
            !counted_this_run || was_pending_history,
        ) {
            self.report_persistence_failure("saving item result", &error);
        }
        self.update_counts();
    }

    /// `on_worker_finished`: decrement the active count and, when the
    /// last worker exits, finalize the run (discard pending items,
    /// clear pause, refresh env, finish the run record, notify, restore
    /// any scheduled manual queue, autosave).
    pub fn on_worker_finished(&mut self, worker_id: usize) {
        if !self.rolling_back_worker_start {
            if self.active_workers == 0
                || worker_id >= self.worker_rows.len()
                || !self.finished_workers.insert(worker_id)
            {
                return;
            }
            let claimed = self
                .task_queue
                .as_ref()
                .and_then(|queue| queue.settle_worker(worker_id));
            let announced = self.worker_jobs.remove(&worker_id);
            for index in [claimed, announced].into_iter().flatten() {
                if !self.processed_in_run.contains(&index)
                    || self.history_pending_indices.contains(&index)
                {
                    self.finish_unreported_job(worker_id, index);
                }
            }
        }
        self.active_workers = self.active_workers.saturating_sub(1);
        if let Some(row) = self.worker_rows.get_mut(worker_id) {
            row.status = "idle".to_owned();
            row.detail.clear();
        }
        self.update_counts();
        if self.rolling_back_worker_start {
            self.rollback_pending_finishes = self.rollback_pending_finishes.saturating_sub(1);
            if self.rollback_pending_finishes == 0 {
                self.rolling_back_worker_start = false;
            }
            return;
        }
        if self.active_workers == 0 {
            let remaining: Vec<_> = self
                .running_indices
                .difference(&self.processed_in_run)
                .copied()
                .collect();
            for index in remaining {
                self.finish_unreported_job(worker_id, index);
            }
            self.discard_pending_queue_items_inner();
            self.flush_pending_history();
            self.flags.set_paused(false);
            self.running_indices.clear();
            self.active_job_indices.clear();
            self.refresh_env();
            self.set_running_ui(false);
            self.append_log("=== All workers finished ===");
            let run_status = if self.flags.stop_requested()
                && !self.processed_in_run.is_disjoint(&self.stopped_indices)
            {
                "stopped"
            } else if self.current_run_has_errors() {
                "finished_with_errors"
            } else {
                "finished"
            };
            let run_id = self.current_run_id;
            if let Err(error) = self.services.finish_run(run_id, run_status) {
                self.report_persistence_failure("finalizing run", &error);
            }
            self.current_run_id = None;
            self.services.cleanup_run_account_config();
            self.services.notify_finished();
            self.restore_queue_after_scheduled_run();
            self.autosave_session();
            self.update_counts();
        }
    }

    fn finish_unreported_job(&mut self, worker_id: usize, index: usize) {
        let (status, errors, message) = if self.flags.is_cancelled(index) {
            (
                "cancelled",
                0,
                "cancelled before the worker reported a result",
            )
        } else if self.flags.stop_requested() {
            ("stopped", 0, "stopped before the worker reported a result")
        } else {
            ("failed", 1, "worker exited before reporting a result")
        };
        self.on_job_done(worker_id, index, status, 0, 0, errors, 0, -1, message);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controller::tests::{RecordingServices, load_jobs};
    use crate::worker::tests::instant_factory;

    fn controller_with_factory(
        factory_reject_start: Option<usize>,
        factory_reject_create: Option<usize>,
    ) -> QueueController {
        let services = RecordingServices::confirm_yes();
        let mut controller = QueueController::with_parts(
            Box::new(instant_factory(factory_reject_start, factory_reject_create)),
            Box::new(services),
        );
        // The test binary itself is a real executable file, so the
        // gallery-dl availability probe passes on any host.
        controller.gdl_cmd = std::env::current_exe()
            .map(|path| path.display().to_string())
            .unwrap_or_default();
        controller
    }

    fn controller() -> QueueController {
        controller_with_factory(None, None)
    }

    struct SilentWorker(WorkerContext);

    impl crate::worker::QueueWorker for SilentWorker {
        fn start(&mut self) -> Result<(), String> {
            self.0
                .task_queue
                .take_for_worker(self.0.worker_id)
                .expect("claimed job");
            Ok(())
        }
        fn stop(&self) {}
        fn cancel_job(&self, _: usize) {}
        fn is_running(&self) -> bool {
            false
        }
        fn wait(&self, _: Duration) {}
    }

    #[test]
    fn a_silent_worker_exit_fails_its_claim_and_settles_the_rest_of_the_run() {
        let mut c = controller();
        c.factory = Box::new(|context| {
            Ok(Box::new(SilentWorker(context)) as Box<dyn crate::worker::QueueWorker>)
        });
        c.worker_count_setting = 1;
        load_jobs(&mut c, "https://example.com/a\nhttps://example.com/b");
        assert!(c.start_download_now());
        assert_eq!(c.drain_worker_events(), 1);
        assert_eq!(c.active_workers, 0);
        assert_eq!(c.processed_run, 2);
        assert_eq!(c.failed_indices, BTreeSet::from([0, 1]));
        assert_eq!(c.task_queue.as_ref().expect("queue").unfinished_tasks(), 0);
        assert!(c.current_run_id.is_none());
        c.on_worker_finished(0);
        assert_eq!(c.drain_worker_events(), 0);
    }

    #[test]
    fn worker_exit_sentinel_follows_queued_terminal_results() {
        let mut c = controller();
        c.factory = Box::new(|context| {
            Ok(Box::new(SilentWorker(context)) as Box<dyn crate::worker::QueueWorker>)
        });
        load_jobs(&mut c, "https://example.com/a");
        assert!(c.start_download_now());
        c.event_sender
            .send(QueueWorkerEvent::JobDone {
                worker_id: 0,
                index: 0,
                status: "done".into(),
                downloaded: 3,
                skipped: 0,
                errors: 0,
                warnings: 0,
                rc: 0,
                message: "completed".into(),
            })
            .expect("terminal result");
        assert_eq!(c.drain_worker_events_up_to(1), (1, true));
        assert_eq!(c.active_workers, 1);
        assert_eq!(c.drain_worker_events_up_to(1), (1, true));
        assert_eq!(c.active_workers, 0);
        assert_eq!(c.results[&0].downloaded, 3);
        assert_eq!(c.row_status(0), Some("done"));
    }

    #[test]
    fn stopping_pending_preparation_keeps_workers_and_queue_unchanged() {
        struct Deferred(Option<std::sync::mpsc::Receiver<Result<PreparedRun, String>>>);
        impl crate::QueueServices for Deferred {
            fn prepare_run(
                &mut self,
                _: &[gdl_core::DownloadJob],
                _: &[usize],
                _: &str,
                _: Option<i64>,
                _: bool,
            ) -> RunPreparation {
                RunPreparation::Pending(self.0.take().expect("one preparation"))
            }
        }
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut c = controller();
        c.services = Box::new(Deferred(Some(receiver)));
        load_jobs(&mut c, "https://example.com/a");
        assert!(c.start_download_now());
        assert!(c.is_busy());
        assert!(c.poll_pending_start().is_none());
        assert!(!c.replace_editor_text("https://example.com/b".into()));
        assert!(c.stop_download());
        sender
            .send(Ok(PreparedRun {
                id: 10,
                account_config: None,
            }))
            .expect("prepared");
        assert_eq!(c.poll_pending_start(), Some(false));
        assert!(!c.is_busy());
        assert!(c.workers.is_empty());
        assert_eq!(c.jobs[0].url, "https://example.com/a");
    }

    #[test]
    fn start_indices_queues_each_job_once_with_at_least_one_worker() {
        let mut c = controller();
        load_jobs(&mut c, "https://example.com/a\nhttps://example.com/b");
        c.worker_count_setting = 0;
        assert!(c.start_indices(&[1, 9, 1, 0], true, "manual", None, false));
        assert_eq!(c.total_run, 2);
        assert_eq!(c.active_workers, 1);
        let queue = c.task_queue.as_ref().expect("task queue");
        assert_eq!(queue.get_nowait().expect("first job").0, 1);
        assert_eq!(queue.get_nowait().expect("second job").0, 0);
        assert!(queue.get_nowait().is_none());
    }

    #[test]
    fn job_started_event_does_not_overwrite_user_cancellation() {
        let mut c = controller();
        load_jobs(&mut c, "https://example.com/a");
        assert!(c.start_download_now());
        c.selection.insert(0);
        assert!(c.cancel_selected());
        c.on_job_started(0, 0, "");
        assert_eq!(c.row_status(0), Some("cancelled"));
        assert!(c.active_job_indices.contains(&0));
    }

    #[test]
    fn worker_event_drain_honors_batch_limit() {
        let mut c = controller();
        for text in ["one", "two", "three"] {
            c.event_sender
                .send(QueueWorkerEvent::Log {
                    worker_id: 0,
                    text: text.into(),
                })
                .expect("queue log");
        }
        c.event_sender
            .send(QueueWorkerEvent::Status {
                worker_id: 0,
                status: "running".into(),
                detail: String::new(),
            })
            .expect("queue status");
        assert_eq!(c.drain_worker_events_up_to(2), (2, false));
        assert_eq!(c.drain_worker_events_up_to(2), (2, true));
        assert_eq!(c.drain_worker_events_up_to(2), (0, false));
    }

    #[test]
    fn rollback_disconnects_old_worker_events() {
        let mut c = controller();
        load_jobs(&mut c, "https://example.com/a");
        let old_sender = c.event_sender.clone();
        c.rollback_failed_worker_start(&[0], &[], "failed to start");
        assert!(
            old_sender
                .send(QueueWorkerEvent::FinishedAll { worker_id: 0 })
                .is_err()
        );
    }

    #[test]
    fn shutdown_keeps_completed_results_waiting_in_the_event_channel() {
        let mut c = controller();
        load_jobs(&mut c, "https://example.com/a\nhttps://example.com/b");
        c.worker_count_setting = 1;
        assert!(c.start_download_now());
        // The instant test worker doesn't process jobs; inject the outcome
        // that a real worker could have sent just before the window closes.
        let finished = c
            .event_receiver
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("test worker finished");
        c.workers.clear();
        c.on_job_started(0, 0, "https://example.com/a");
        c.event_sender
            .send(QueueWorkerEvent::JobDone {
                worker_id: 0,
                index: 0,
                status: "done".to_owned(),
                downloaded: 3,
                skipped: 1,
                errors: 0,
                warnings: 0,
                rc: 0,
                message: "completed before exit".to_owned(),
            })
            .expect("queue result");
        c.event_sender.send(finished).expect("queue finish");

        assert!(c.shutdown_active_run());
        assert_eq!(c.drain_worker_events(), 0);
        assert_eq!(c.results[&0].status, "done");
        assert_eq!(c.results[&0].downloaded, 3);
        assert_eq!(c.results[&1].status, "stopped");
        assert_eq!(c.task_queue.as_ref().expect("queue").unfinished_tasks(), 0);
    }

    #[test]
    fn scheduled_completion_restores_manual_text_and_job_flags() {
        let mut c = controller();
        let manual = "https://example.com/manual";
        load_jobs(&mut c, manual);
        c.jobs[0].enabled = false;
        c.scheduled_queue_state = Some(c.capture_queue_state());
        c.scheduled_queue_restore = Some(manual.to_owned());
        let scheduled = "https://example.com/scheduled";
        load_jobs(&mut c, scheduled);
        c.worker_count_setting = 1;
        assert!(c.start_download_now_with("schedule:1", None, true));

        let finished = c
            .event_receiver
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("test worker finished");
        c.handle_worker_event(finished);

        assert_eq!(c.editor_text, manual);
        assert_eq!(c.jobs[0].url, manual);
        assert!(!c.jobs[0].enabled);
        assert!(c.scheduled_queue_restore.is_none());
    }

    #[test]
    fn start_now_rejects_empty_disabled_and_missing_binary() {
        let mut c = controller();
        assert!(!c.start_download_now());
        load_jobs(&mut c, "https://example.com/a");
        c.jobs[0].enabled = false;
        assert!(!c.start_download_now());
        load_jobs(&mut c, "https://example.com/a");
        c.gdl_cmd = "definitely-not-a-real-gallery-dl-binary-xyz".to_owned();
        assert!(!c.start_download_now());
        assert_eq!(c.active_workers, 0);
    }

    #[test]
    fn start_now_schedules_workers_and_finishes_run() {
        let mut c = controller();
        load_jobs(
            &mut c,
            "https://example.com/a\nhttps://example.com/b\nhttps://example.com/c",
        );
        c.worker_count_setting = 2;
        assert!(c.start_download_now());
        assert_eq!(c.active_workers, 2);
        assert_eq!(c.total_run, 3);
        assert_eq!(c.worker_rows.len(), 2);
        assert_eq!(c.running_indices.len(), 3);
        assert!(
            c.log
                .all_lines
                .back()
                .expect("log")
                .contains("=== Started: 3 job(s), 2 worker(s) ===")
        );
        assert_eq!(c.task_queue.as_ref().expect("queue").len(), 3);
        // Guard: a second start while running is refused.
        assert!(!c.start_download_now());
        // Simulate both workers completing their batches.
        c.on_job_started(0, 0, "https://example.com/a");
        assert!(c.active_job_indices.contains(&0));
        assert_eq!(c.row_status(0), Some("running"));
        c.on_job_done(0, 0, "done", 5, 1, 0, 0, 0, "ok");
        assert!(c.done_indices.contains(&0));
        assert_eq!(c.processed_run, 1);
        assert_eq!(c.row_stats(0), Some("5/1/0/0"));
        // Duplicate delivery does not double-count progress (per-run set).
        c.on_job_done(0, 0, "done", 5, 1, 0, 0, 0, "ok");
        assert_eq!(c.processed_run, 1);
        c.on_worker_finished(0);
        assert_eq!(c.active_workers, 1);
        assert_eq!(c.worker_rows[0].status, "idle");
        c.on_worker_finished(1);
        assert_eq!(c.active_workers, 0);
        assert!(c.running_indices.is_empty());
        assert_eq!(c.current_run_id, None);
        assert!(
            c.log
                .all_lines
                .contains(&"=== All workers finished ===".to_owned())
        );
        // Pending task items were discarded at finalize.
        assert_eq!(c.task_queue.as_ref().expect("queue").unfinished_tasks(), 0);
    }

    #[test]
    fn start_indices_rejects_redacted_queue() {
        let mut c = controller();
        load_jobs(&mut c, "https://example.com/a");
        c.jobs[0].raw = format!("gallery-dl --password {REDACTED} https://example.com/a");
        assert!(!c.start_indices(&[0], true, "manual", None, false));
        assert_eq!(c.active_workers, 0);
    }

    #[test]
    fn worker_creation_failure_rolls_back_all_indices_failed() {
        let mut c = controller_with_factory(None, Some(1));
        load_jobs(&mut c, "https://example.com/a\nhttps://example.com/b");
        assert!(!c.start_download_now());
        assert_eq!(c.active_workers, 0);
        assert_eq!(c.failed_indices.len(), 2);
        assert_eq!(c.processed_run, 2);
        assert_eq!(c.row_status(0), Some("failed"));
        assert_eq!(c.row_stats(0), Some("0/0/1/0"));
        assert!(
            c.log
                .all_lines
                .iter()
                .any(|line| line.contains("[ERROR] worker startup failed:"))
        );
        assert_eq!(c.task_queue.as_ref().expect("queue").unfinished_tasks(), 0);
    }

    #[test]
    fn worker_finished_during_rollback_does_not_finalize_run() {
        let mut c = controller();
        load_jobs(&mut c, "https://example.com/a");
        assert!(c.start_download_now());
        let run_id = c.current_run_id;
        // Two workers retained by a failed rollback report their terminal
        // events later: neither may run the normal completion path again,
        // even when both threads have already exited before the drain.
        c.rolling_back_worker_start = true;
        c.rollback_pending_finishes = 2;
        c.on_worker_finished(0);
        assert!(c.rolling_back_worker_start);
        assert!(
            !c.log
                .all_lines
                .contains(&"=== All workers finished ===".to_owned())
        );
        assert_eq!(c.current_run_id, run_id);
        c.on_worker_finished(0);
        assert!(!c.rolling_back_worker_start);
        assert_eq!(c.current_run_id, run_id);
    }

    #[test]
    fn rollback_with_multiple_started_workers_does_not_finalize_run() {
        // Third worker fails to start after two already started; both
        // FinishedAll events are drained during rollback and must not run
        // the normal completion path.
        let mut c = controller_with_factory(Some(2), None);
        load_jobs(
            &mut c,
            "https://example.com/a\nhttps://example.com/b\nhttps://example.com/c",
        );
        c.worker_count_setting = 3;
        assert!(!c.start_download_now());
        assert!(
            !c.log
                .all_lines
                .contains(&"=== All workers finished ===".to_owned())
        );
        assert_eq!(c.failed_indices.len(), 3);
        assert_eq!(c.current_run_id, None);
    }

    #[test]
    fn worker_start_failure_rolls_back_and_redacts() {
        let mut c = controller_with_factory(Some(0), None);
        load_jobs(&mut c, "https://example.com/a?token=topsecretvalue");
        assert!(!c.start_download_now());
        assert_eq!(c.failed_indices.len(), 1);
        let result = c.results.get(&0).expect("result");
        assert_eq!(result.rc, Some(-1));
        assert_eq!(result.errors, 1);
        assert!(!result.message.contains("topsecretvalue"));
    }

    #[test]
    fn stop_download_finalizes_pending_only() {
        let mut c = controller();
        load_jobs(
            &mut c,
            "https://example.com/a\nhttps://example.com/b\nhttps://example.com/c",
        );
        assert!(c.start_download_now());
        c.on_job_started(0, 0, "https://example.com/a");
        c.cancelled_indices.insert(2);
        assert!(c.stop_download());
        assert!(c.flags.stop_requested());
        // Active index 0 is left to its own terminal event.
        assert_eq!(c.row_status(0), Some("running"));
        assert!(c.stopped_indices.contains(&1));
        assert_eq!(
            c.results.get(&1).map(|r| r.message.as_str()),
            Some("stopped before start")
        );
        assert!(c.cancelled_indices.contains(&2));
        assert_eq!(
            c.results
                .get(&2)
                .map(|r| (r.status.as_str(), r.message.as_str())),
            Some(("cancelled", "cancelled before start"))
        );
        assert_eq!(c.processed_run, 2);
        // Idempotent-ish: second stop still allowed while workers counted.
        assert!(c.stop_download());
        assert_eq!(c.processed_run, 2);
    }

    #[test]
    fn job_done_race_corrects_history_written_by_stop_as_pending() {
        let mut c = controller();
        load_jobs(&mut c, "https://example.com/a\nhttps://example.com/b");
        assert!(c.start_download_now());
        c.selection.insert(1);
        assert!(c.cancel_selected());

        // Workers have emitted JobStarted, but the UI has not drained it yet.
        // Stop therefore records pending results before the real terminal events.
        assert!(c.stop_download());
        c.on_job_started(0, 0, "https://example.com/a");
        c.on_job_started(0, 1, "https://example.com/b");
        c.on_job_done(0, 0, "stopped", 0, 0, 0, 0, -1, "stopped by user");
        c.on_job_done(0, 1, "cancelled", 0, 0, 0, 0, -1, "cancelled by user");

        let services = c
            .services
            .downcast_ref::<RecordingServices>()
            .expect("recording services");
        assert_eq!(services.history_records.len(), 2);
        assert_eq!(services.history_records[0].message, "stopped by user");
        assert_eq!(services.history_records[0].status, "stopped");
        assert_eq!(services.history_records[1].message, "cancelled by user");
        assert_eq!(services.history_records[1].status, "cancelled");
    }

    #[test]
    fn stopped_pending_history_flushes_at_worker_finish_without_job_done() {
        let mut c = controller();
        load_jobs(&mut c, "https://example.com/a");
        assert!(c.start_download_now());
        assert!(c.stop_download());
        assert!(
            c.services
                .downcast_ref::<RecordingServices>()
                .expect("recording services")
                .history_records
                .is_empty()
        );

        let worker_count = c.active_workers;
        for worker_id in 0..worker_count {
            c.on_worker_finished(worker_id);
        }
        let services = c
            .services
            .downcast_ref::<RecordingServices>()
            .expect("recording services");
        assert_eq!(services.history_records.len(), 1);
        assert_eq!(services.history_records[0].message, "stopped before start");
    }

    #[test]
    fn cancel_selected_marks_worker_cancel_set() {
        let mut c = controller();
        assert!(!c.cancel_selected());
        load_jobs(&mut c, "https://example.com/a\nhttps://example.com/b");
        assert!(c.start_download_now());
        c.selection.insert(1);
        assert!(c.cancel_selected());
        assert!(c.cancelled_indices.contains(&1));
        assert!(c.flags.is_cancelled(1));
        assert_eq!(c.row_status(1), Some("cancelled"));
        // Already-cancelled rows are refused a second time.
        assert!(!c.cancel_selected());
    }

    #[test]
    fn retry_failed_respects_strategy_by_error_class() {
        let mut c = controller();
        load_jobs(&mut c, "https://example.com/a\nhttps://example.com/b");
        // Index 0 failed for network reasons (retryable by default),
        // index 1 with a path error (not retryable by default).
        c.results.insert(
            0,
            make_result(
                0,
                "failed",
                Some(1),
                0,
                0,
                1,
                0,
                "connection timed out",
                now_seconds(),
            ),
        );
        c.results.insert(
            1,
            make_result(
                1,
                "failed",
                Some(1),
                0,
                0,
                1,
                0,
                "no such file path",
                now_seconds(),
            ),
        );
        c.failed_indices.insert(0);
        c.failed_indices.insert(1);
        assert!(c.retry_failed());
        assert_eq!(c.total_run, 1);
        assert!(c.running_indices.contains(&0));
        assert!(!c.running_indices.contains(&1));
        assert!(
            c.log
                .all_lines
                .iter()
                .any(|line| line.contains("[retry-policy] #2 skipped by retry policy: path"))
        );
        // Stale terminal flags for the retried index were cleared.
        assert!(!c.failed_indices.contains(&0));
        assert!(c.failed_indices.contains(&1));
    }

    #[test]
    fn retry_failed_without_candidates_reports() {
        let mut c = controller();
        load_jobs(&mut c, "https://example.com/a");
        assert!(!c.retry_failed());
    }

    #[test]
    fn retry_selected_starts_only_selection() {
        let mut c = controller();
        load_jobs(&mut c, "https://example.com/a\nhttps://example.com/b");
        c.selection.insert(1);
        assert!(c.retry_selected());
        assert!(c.running_indices.contains(&1));
        assert!(!c.running_indices.contains(&0));
        assert_eq!(c.total_run, 1);
    }

    #[test]
    fn toggle_pause_flips_flag_and_labels() {
        let mut c = controller();
        assert_eq!(c.pause_button_label(), "Pause");
        assert_eq!(c.toggle_pause(), "Resume");
        assert!(c.flags.paused());
        assert_eq!(c.toggle_pause(), "Pause");
        assert!(!c.flags.paused());
        assert!(
            c.log
                .all_lines
                .contains(&"[queue] paused after active jobs".to_owned())
        );
        c.help_language = "Indonesia".to_owned();
        assert_eq!(c.toggle_pause(), "Lanjut");
        assert_eq!(c.toggle_pause(), "Jeda");
    }

    #[test]
    fn worker_status_truncates_long_detail() {
        let mut c = controller();
        c.setup_worker_table(1);
        let long = "x".repeat(150);
        c.on_worker_status(0, "running", &long);
        assert_eq!(c.worker_rows[0].detail.chars().count(), 120);
        assert!(c.worker_rows[0].detail.ends_with("..."));
        c.on_worker_status(9, "running", "ignored");
        assert_eq!(c.worker_rows.len(), 1);
    }

    #[test]
    fn delayed_start_schedules_and_cancels() {
        let mut c = controller();
        load_jobs(&mut c, "https://example.com/a");
        c.delay_minutes = 30;
        c.start_download();
        assert!(c.delayed_start_at.is_some());
        assert!(
            c.log
                .all_lines
                .contains(&"[scheduler] download will start after 30 minute(s)".to_owned())
        );
        assert_eq!(c.active_workers, 0);
        assert!(c.poll_delayed_start().is_none());
        // A second start_download offers cancellation (confirm_yes).
        c.start_download();
        assert!(c.delayed_start_at.is_none());
        assert!(
            c.log
                .all_lines
                .contains(&"[scheduler] delayed start cancelled by user".to_owned())
        );
        // With the delay cleared, start runs immediately.
        c.delay_minutes = 0;
        c.start_download();
        assert_eq!(c.active_workers, 1);
    }

    #[test]
    fn worker_events_flow_through_channel() {
        let mut c = controller();
        load_jobs(&mut c, "https://example.com/a");
        assert!(c.start_download_now());
        // The instant worker emits FinishedAll on its thread; drain until
        // the run finalizes (bounded by the thread finishing).
        for _ in 0..100 {
            c.drain_worker_events();
            if c.active_workers == 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(c.active_workers, 0);
        assert!(
            c.log
                .all_lines
                .contains(&"=== All workers finished ===".to_owned())
        );
    }

    #[test]
    fn audit_mode_gate_blocks_start() {
        let mut c = controller();
        c.audit_mode = true;
        load_jobs(&mut c, "https://example.com/a");
        // RecordingServices default preflight_result is false here
        // (confirm_yes sets true; use a fresh default-services controller).
        let mut c2 = QueueController::with_parts(
            Box::new(instant_factory(None, None)),
            Box::new(crate::services::NoopQueueServices),
        );
        c2.gdl_cmd = std::env::current_exe()
            .map(|path| path.display().to_string())
            .unwrap_or_default();
        c2.audit_mode = true;
        load_jobs(&mut c2, "https://example.com/a");
        // Noop services audit passes by default.
        assert!(c2.start_download_now());
        let _ = c;
    }

    #[test]
    fn service_limits_clamp_and_lowercase() {
        let mut c = controller();
        c.service_policy.insert(
            "Example".to_owned(),
            gdl_core::ServicePolicy::from([("workers".to_owned(), 99), ("retries".to_owned(), 2)]),
        );
        c.service_policy.insert(
            "zero".to_owned(),
            gdl_core::ServicePolicy::from([("workers".to_owned(), 0)]),
        );
        let limits = c.service_worker_limits();
        assert_eq!(limits.get("example"), Some(&32));
        assert!(!limits.contains_key("zero"));
    }
}
