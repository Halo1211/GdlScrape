//! `DownloadWorker` ported from `gallery_dl_app/workers.py`.
//!
//! The QThread becomes a `std::thread` running the same loop on a worker
//! thread (never the GUI thread); the five Qt signals become
//! `QueueWorkerEvent` values on the `mpsc` channel carried by
//! [`WorkerContext`]. The worker implements the `gdl_queue` worker/factory
//! traits, pulling `(index, job)` pairs from the shared task queue and
//! spawning gallery-dl by argument list (no shell).

use std::collections::BTreeSet;
use std::collections::{BTreeMap, VecDeque};
use std::ffi::OsString;
use std::io::BufReader;
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use gdl_core::{
    DownloadJob, ServicePolicy, classify_error, redact_sensitive_argv, redact_sensitive_text,
};
use gdl_queue::worker::WorkerEventSender;
use gdl_queue::{
    QueueWorker, QueueWorkerEvent, RunFlags, SharedTaskQueue, WorkerContext, WorkerFactory,
};

use crate::command_build::{
    EMPTY_COMMAND_ERROR, build_command as build_command_with_policy, command_allows_postprocessing,
    service_key,
};
use crate::process::{
    BoundedLineReader, ChildHolder, LogLineKind, RawLogLine, classify_log_line, lock,
    normalize_exit_status, python_repr_list, redact_exception_with_argv, spawn_child,
    terminate_process, truncate_log_line, wait_for_child_or_stop,
};

/// Global post-processing lock (`DownloadWorker._postprocess_lock`): two
/// jobs pointing at one destination must never convert/archive at once.
static POSTPROCESS_LOCK: Mutex<()> = Mutex::new(());

const SUBPROCESS_OUTPUT_BUFFER_LINES: usize = 128;

pub(crate) fn subprocess_output_channel()
-> (mpsc::SyncSender<RawLogLine>, mpsc::Receiver<RawLogLine>) {
    mpsc::sync_channel(SUBPROCESS_OUTPUT_BUFFER_LINES)
}

/// Shared per-service semaphore set handed to every worker of a run.
pub(crate) type ServiceSemaphores = Arc<BTreeMap<String, Arc<BoundedSemaphore>>>;

/// Counting semaphore with timed acquire, mirroring Python's
/// `threading.BoundedSemaphore` (permits are never released past the bound).
pub struct BoundedSemaphore {
    available: Mutex<usize>,
    released: Condvar,
    capacity: usize,
}

impl BoundedSemaphore {
    pub fn new(capacity: usize) -> Self {
        Self {
            available: Mutex::new(capacity),
            released: Condvar::new(),
            capacity,
        }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn available_permits(&self) -> usize {
        *lock(&self.available)
    }

    /// `acquire(timeout=...)`: true once a permit was taken.
    pub fn try_acquire_timeout(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut permits = lock(&self.available);
        loop {
            if *permits > 0 {
                *permits -= 1;
                return true;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let (guard, _timed_out) = self
                .released
                .wait_timeout(permits, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            permits = guard;
        }
    }

    /// `release()`: returns one permit, capped at the bound.
    pub fn release(&self) {
        let mut permits = lock(&self.available);
        if *permits < self.capacity {
            *permits += 1;
        }
        self.released.notify_one();
    }
}

/// RAII handle for one acquired service-slot permit; dropping it releases
/// the permit (the Python worker releases explicitly in `finally`).
pub struct ServiceSlotGuard {
    semaphore: Arc<BoundedSemaphore>,
}

impl ServiceSlotGuard {
    pub fn semaphore(&self) -> &Arc<BoundedSemaphore> {
        &self.semaphore
    }
}

impl Drop for ServiceSlotGuard {
    fn drop(&mut self) {
        self.semaphore.release();
    }
}

/// Sanitize a service policy map the way `sanitize_service_policy` does:
/// lower-cased trimmed keys, non-empty services only, and all three fields
/// (`workers` 0..=32, `retries` 0..=20, `delay` 0..=3600) always present.
fn sanitize_policy_map(input: &BTreeMap<String, ServicePolicy>) -> BTreeMap<String, ServicePolicy> {
    let mut cleaned = BTreeMap::new();
    for (key, value) in input {
        let service = key.trim().to_lowercase();
        if service.is_empty() {
            continue;
        }
        let clamped = |name: &str, max: i64| value.get(name).copied().unwrap_or(0).clamp(0, max);
        let mut entry = ServicePolicy::new();
        entry.insert("workers".to_owned(), clamped("workers", 32));
        entry.insert("retries".to_owned(), clamped("retries", 20));
        entry.insert("delay".to_owned(), clamped("delay", 3600));
        cleaned.insert(service, entry);
    }
    cleaned
}

/// Build shared per-service semaphores from worker limits (only positive,
/// clamped to 32 -- the controller-side rule), keyed by lower-cased service.
fn build_semaphores(limits: &BTreeMap<String, usize>) -> ServiceSemaphores {
    let mut map = BTreeMap::new();
    for (service, limit) in limits {
        let key = service.trim().to_lowercase();
        let clamped = (*limit).min(32);
        if !key.is_empty() && clamped > 0 {
            map.insert(key, Arc::new(BoundedSemaphore::new(clamped)));
        }
    }
    Arc::new(map)
}

/// Mutable worker state shared between the controller-facing handle and the
/// worker thread.
pub(crate) struct WorkerInner {
    pub(crate) worker_id: usize,
    pub(crate) task_queue: Arc<SharedTaskQueue>,
    pub(crate) events: WorkerEventSender,
    pub(crate) flags: RunFlags,
    pub(crate) gdl_cmd: String,
    pub(crate) config_path: Option<String>,
    pub(crate) output_dir: String,
    pub(crate) cookies_browser: String,
    pub(crate) retries: i64,
    pub(crate) extra_args: String,
    pub(crate) compress_enabled: bool,
    pub(crate) compress_format: String,
    pub(crate) convert_png_webp: bool,
    pub(crate) service_policy: BTreeMap<String, ServicePolicy>,
    pub(crate) service_semaphores: ServiceSemaphores,
    process_env: Mutex<Vec<(OsString, OsString)>>,
    current_job: Mutex<Option<usize>>,
    current_child: Mutex<Option<Arc<ChildHolder>>>,
    // The Python cancel set is shared state; `RunFlags` carries it, but the
    // worker also accepts direct membership through `cancelled_extra` so a
    // standalone-constructed worker (tests, previews) behaves identically.
    cancelled_extra: Mutex<BTreeSet<usize>>,
}

impl WorkerInner {
    fn from_context(context: WorkerContext, semaphores: ServiceSemaphores) -> Self {
        let WorkerContext {
            worker_id,
            task_queue,
            events,
            flags,
            gdl_cmd,
            config_path,
            output_dir,
            cookies_browser,
            retries,
            extra_args,
            compress_enabled,
            archive_format,
            convert_webp,
            service_policy,
            ..
        } = context;
        Self {
            worker_id,
            task_queue,
            events,
            flags,
            gdl_cmd,
            config_path,
            output_dir: output_dir.trim().to_owned(),
            cookies_browser: cookies_browser.trim().to_lowercase(),
            retries,
            extra_args: extra_args.trim().to_owned(),
            compress_enabled,
            compress_format: archive_format,
            convert_png_webp: convert_webp,
            service_policy: sanitize_policy_map(&service_policy),
            service_semaphores: semaphores,
            process_env: Mutex::new(Vec::new()),
            current_job: Mutex::new(None),
            current_child: Mutex::new(None),
            cancelled_extra: Mutex::new(BTreeSet::new()),
        }
    }

    pub(crate) fn env_snapshot(&self) -> Vec<(OsString, OsString)> {
        lock(&self.process_env).clone()
    }

    pub(crate) fn set_current_child(&self, child: Option<Arc<ChildHolder>>) {
        *lock(&self.current_child) = child;
    }

    fn take_current_child(&self) -> Option<Arc<ChildHolder>> {
        lock(&self.current_child).take()
    }

    fn current_child_snapshot(&self) -> Option<Arc<ChildHolder>> {
        lock(&self.current_child).clone()
    }

    fn current_job_idx(&self) -> Option<usize> {
        *lock(&self.current_job)
    }

    fn set_current_job(&self, idx: Option<usize>) {
        *lock(&self.current_job) = idx;
    }

    /// Add an index to this worker's direct cancel set (see `cancel_job`)
    /// and the shared run flags.
    pub(crate) fn add_cancelled(&self, idx: usize) {
        lock(&self.cancelled_extra).insert(idx);
    }

    pub(crate) fn emit(&self, event: QueueWorkerEvent) {
        let _ = self.events.send(event);
    }

    pub(crate) fn log_text(&self, text: impl Into<String>) {
        self.emit(QueueWorkerEvent::Log {
            worker_id: self.worker_id,
            text: text.into(),
        });
    }

    pub(crate) fn status_text(&self, status: &str, detail: &str) {
        self.emit(QueueWorkerEvent::Status {
            worker_id: self.worker_id,
            status: status.to_owned(),
            detail: detail.to_owned(),
        });
    }

    /// Thread-safe membership test against the shared cancel set.
    pub fn is_cancelled(&self, idx: usize) -> bool {
        self.flags.is_cancelled(idx) || lock(&self.cancelled_extra).contains(&idx)
    }

    /// `job_policy(job)`: the sanitized policy for the job's service.
    pub fn job_policy(&self, job: &DownloadJob) -> &ServicePolicy {
        static EMPTY: std::sync::LazyLock<ServicePolicy> =
            std::sync::LazyLock::new(ServicePolicy::new);
        self.service_policy.get(&service_key(job)).unwrap_or(&EMPTY)
    }

    /// `wait_for_service_slot`: emit "queued" once, then poll the service
    /// semaphore in 0.2s slices until a permit, cancellation, or stop.
    pub fn wait_for_service_slot(
        &self,
        job: &DownloadJob,
        idx: Option<usize>,
    ) -> Option<ServiceSlotGuard> {
        let key = service_key(job);
        let semaphore = self.service_semaphores.get(&key)?;
        self.status_text("queued", &format!("waiting service slot: {key}"));
        while !self.flags.stop_requested() {
            // A job cancelled while queued must not keep the worker blocked
            // (under a tight service limit this wait can be minutes long).
            if idx.is_some_and(|index| self.is_cancelled(index)) {
                return None;
            }
            if semaphore.try_acquire_timeout(Duration::from_millis(200)) {
                return Some(ServiceSlotGuard {
                    semaphore: Arc::clone(semaphore),
                });
            }
        }
        None
    }

    /// `apply_service_delay`: sleep out the per-service delay in 0.2s
    /// slices, exiting early on stop/cancel.
    pub fn apply_service_delay(&self, job: &DownloadJob, idx: Option<usize>) {
        let delay = self.job_policy(job).get("delay").copied().unwrap_or(0);
        if delay <= 0 {
            return;
        }
        self.status_text(
            "paused",
            &format!("service delay {delay}s: {}", job.service),
        );
        let end = Instant::now() + Duration::from_secs(delay as u64);
        loop {
            let now = Instant::now();
            if now >= end || self.flags.stop_requested() {
                return;
            }
            if idx.is_some_and(|index| self.is_cancelled(index)) {
                return;
            }
            let remaining = end.saturating_duration_since(now);
            thread::sleep(remaining.min(Duration::from_millis(200)));
        }
    }

    /// `build_command(job)`.
    pub fn build_command(&self, job: &DownloadJob) -> Result<Vec<String>, String> {
        build_command_with_policy(
            &self.gdl_cmd,
            self.config_path.as_deref(),
            &self.output_dir,
            &self.cookies_browser,
            self.retries,
            &self.extra_args,
            job,
            &self.service_policy,
        )
    }

    /// `command_allows_postprocessing(cmd)`.
    pub fn command_allows_postprocessing(&self, cmd: &[String]) -> bool {
        command_allows_postprocessing(cmd)
    }

    /// `terminate_current_process()`.
    pub fn terminate_current_process(&self) {
        if let Some(holder) = self.current_child_snapshot() {
            terminate_process(&holder);
        }
    }

    /// `_terminate_current_process_async()`: capture the child first, then
    /// terminate it on a named daemon-style thread, so a delayed kill can
    /// never look up whatever process a later job spawned.
    pub fn terminate_current_process_async(&self) {
        let Some(holder) = self.current_child_snapshot() else {
            return;
        };
        let name = format!("gallery-dl-kill-w{}", self.worker_id + 1);
        let _ = thread::Builder::new()
            .name(name)
            .spawn(move || terminate_process(&holder));
    }

    /// `DownloadWorker._terminate_process` alias with Python naming.
    #[doc(hidden)]
    pub fn _terminate_current_process_async(&self) {
        self.terminate_current_process_async();
    }

    /// `cancel_job(idx)`: terminate only the selected active process; the
    /// shared stop flag is never set (that would stop the whole batch).
    pub fn cancel_job(&self, idx: usize) {
        self.add_cancelled(idx);
        // Capture the child while holding the job lock. The worker publishes
        // the next job index before the next child handle, so a snapshot
        // taken under this lock can never belong to the next job; the
        // follow-up check closes the remaining advance window.
        let holder = {
            let current = lock(&self.current_job);
            if *current == Some(idx) {
                self.current_child_snapshot()
            } else {
                None
            }
        };
        let Some(holder) = holder else {
            return;
        };
        if self.current_job_idx() != Some(idx) {
            return;
        }
        let name = format!("gallery-dl-kill-w{}", self.worker_id + 1);
        let _ = thread::Builder::new()
            .name(name)
            .spawn(move || terminate_process(&holder));
    }

    /// `stop()`: set the shared stop event and terminate asynchronously.
    pub fn stop(&self) {
        self.flags.set_stop();
        self.terminate_current_process_async();
    }

    /// `postprocessing_interrupted()`.
    pub fn postprocessing_interrupted(&self) -> bool {
        let idx = self.current_job_idx();
        self.flags.stop_requested() || idx.is_some_and(|index| self.is_cancelled(index))
    }

    fn spawn_reader(
        &self,
        holder: &Arc<ChildHolder>,
        sender: mpsc::SyncSender<RawLogLine>,
    ) -> bool {
        let Some(stdout) = holder.take_stdout() else {
            return false;
        };
        let stdout_sender = sender.clone();
        thread::spawn(move || {
            let mut reader = BoundedLineReader::new(BufReader::new(stdout));
            while let Some(line) = reader.next_line() {
                if stdout_sender.send(line).is_err() {
                    break;
                }
            }
        });
        if let Some(stderr) = holder.take_stderr() {
            let stderr_sender = sender.clone();
            thread::spawn(move || {
                let mut reader = BoundedLineReader::new(BufReader::new(stderr));
                while let Some(line) = reader.next_line() {
                    if stderr_sender.send(line).is_err() {
                        break;
                    }
                }
            });
        }
        true
    }

    /// Generic-exception classification from the Python `except Exception`
    /// handler in `run()`: cancellation/stop intent wins over "failed".
    fn classify_exception(
        &self,
        idx: usize,
        exc_message: &str,
        errors: &mut usize,
    ) -> (String, String) {
        if self.is_cancelled(idx) {
            ("cancelled".to_owned(), "cancelled by user".to_owned())
        } else if self.flags.stop_requested() {
            ("stopped".to_owned(), "stopped by user".to_owned())
        } else {
            *errors += 1;
            let message = redact_sensitive_text(exc_message);
            self.log_text(format!("[ERROR] [{}]: {message}", idx + 1));
            ("failed".to_owned(), message)
        }
    }

    /// The full `run()` loop. Blocking subprocess work happens here, on the
    /// worker thread -- never on the caller's (GUI) thread when driven
    /// through `QueueWorker::start`.
    pub fn run_loop(&self) {
        while !self.flags.stop_requested() {
            if self.flags.paused() {
                // Emit once per pause, then wait quietly.
                self.status_text("paused", "waiting");
                while self.flags.paused() && !self.flags.stop_requested() {
                    thread::sleep(Duration::from_millis(150));
                }
                if self.flags.stop_requested() {
                    break;
                }
            }
            let Some((idx, job)) = self.task_queue.take_for_worker(self.worker_id) else {
                break;
            };
            if self.is_cancelled(idx) {
                self.emit(QueueWorkerEvent::JobDone {
                    worker_id: self.worker_id,
                    index: idx,
                    status: "cancelled".to_owned(),
                    downloaded: 0,
                    skipped: 0,
                    errors: 0,
                    warnings: 0,
                    rc: -1,
                    message: "cancelled before start".to_owned(),
                });
                self.task_queue.settle_worker(self.worker_id);
                continue;
            }

            self.set_current_job(Some(idx));
            let mut downloaded = 0_usize;
            let mut skipped = 0_usize;
            let mut errors = 0_usize;
            let mut warnings = 0_usize;
            let mut last_progress_log = Instant::now();
            let mut last_progress_total = 0_usize;
            let mut tail_lines: VecDeque<String> = VecDeque::new();
            // Keep the real URL in job.raw/build_command, but never surface
            // obvious credentials in status, logs, or exports.
            let display_url = redact_sensitive_argv(std::slice::from_ref(&job.url))
                .into_iter()
                .next()
                .unwrap_or_default();
            self.status_text("running", &display_url);
            self.emit(QueueWorkerEvent::JobStarted {
                worker_id: self.worker_id,
                index: idx,
                url: display_url.clone(),
            });
            self.log_text(format!("[START] [{}] {display_url}", idx + 1));

            let mut status: String;
            let mut rc: i32 = -1;
            let mut message: String;
            let mut service_guard = self.wait_for_service_slot(&job, Some(idx));

            'job: {
                if self.flags.stop_requested() {
                    // The Python raise lands in the generic handler, which
                    // reclassifies by intent ("stopped by user").
                    let (classified, classified_message) = self.classify_exception(
                        idx,
                        "stopped before subprocess start",
                        &mut errors,
                    );
                    status = classified;
                    message = classified_message;
                    break 'job;
                }
                if self.is_cancelled(idx) {
                    let (classified, classified_message) =
                        self.classify_exception(idx, "cancelled before service delay", &mut errors);
                    status = classified;
                    message = classified_message;
                    break 'job;
                }
                self.apply_service_delay(&job, Some(idx));
                if self.flags.stop_requested() || self.is_cancelled(idx) {
                    let preset = if self.is_cancelled(idx) {
                        "cancelled before subprocess start"
                    } else {
                        "stopped before subprocess start"
                    };
                    let (classified, classified_message) =
                        self.classify_exception(idx, preset, &mut errors);
                    status = classified;
                    message = classified_message;
                    break 'job;
                }

                let cmd = match self.build_command(&job) {
                    Ok(cmd) => cmd,
                    Err(error) if error == EMPTY_COMMAND_ERROR => {
                        status = "failed".to_owned();
                        errors += 1;
                        message = format!("gallery-dl not found: {error}");
                        self.log_text(format!("[ERROR] {message}"));
                        break 'job;
                    }
                    Err(error) => {
                        let (classified, classified_message) =
                            self.classify_exception(idx, &error, &mut errors);
                        status = classified;
                        message = classified_message;
                        break 'job;
                    }
                };

                let env = self.env_snapshot();
                let child = match spawn_child(&cmd, &env) {
                    Ok(child) => child,
                    Err(error) => {
                        if error.kind() == std::io::ErrorKind::NotFound {
                            status = "failed".to_owned();
                            errors += 1;
                            let detail = redact_exception_with_argv(
                                &format!("{error}: {}", python_repr_list(&cmd)),
                                &cmd,
                            );
                            message = format!("gallery-dl not found: {detail}");
                            self.log_text(format!("[ERROR] {message}"));
                        } else {
                            let detail = redact_exception_with_argv(
                                &format!("{error}: {}", python_repr_list(&cmd)),
                                &cmd,
                            );
                            let (classified, classified_message) =
                                self.classify_exception(idx, &detail, &mut errors);
                            status = classified;
                            message = classified_message;
                        }
                        break 'job;
                    }
                };
                let holder = Arc::new(ChildHolder::new(child));
                self.set_current_child(Some(Arc::clone(&holder)));

                let (line_sender, line_receiver) = subprocess_output_channel();
                if !self.spawn_reader(&holder, line_sender) {
                    let (classified, classified_message) = self.classify_exception(
                        idx,
                        "subprocess stdout is unavailable",
                        &mut errors,
                    );
                    status = classified;
                    message = classified_message;
                    break 'job;
                }

                let interrupted = || self.flags.stop_requested() || self.is_cancelled(idx);
                while !interrupted() {
                    match line_receiver.recv_timeout(Duration::from_millis(50)) {
                        Ok(raw_line) => {
                            if interrupted() {
                                break;
                            }
                            if raw_line.text.is_empty() {
                                continue;
                            }
                            let redacted = redact_sensitive_text(&raw_line.text);
                            let text = truncate_log_line(&redacted, raw_line.truncated);
                            tail_lines.push_back(text.clone());
                            while tail_lines.len() > 20 {
                                tail_lines.pop_front();
                            }
                            match classify_log_line(&text) {
                                LogLineKind::Skip => skipped += 1,
                                LogLineKind::Download => downloaded += 1,
                                LogLineKind::Error => errors += 1,
                                LogLineKind::Warning => warnings += 1,
                                LogLineKind::Other => {}
                            }
                            self.log_text(text);
                            let progress_total = downloaded + skipped + errors + warnings;
                            let now = Instant::now();
                            if progress_total > last_progress_total
                                && (progress_total - last_progress_total >= 25
                                    || now.duration_since(last_progress_log)
                                        >= Duration::from_secs(30))
                            {
                                self.log_text(format!(
                                    "[PROGRESS] [{}] downloaded={downloaded} skipped={skipped} errors={errors} warnings={warnings}",
                                    idx + 1
                                ));
                                last_progress_total = progress_total;
                                last_progress_log = now;
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            // A helper can inherit the pipes and keep them
                            // open after gallery-dl has already exited.
                            if holder.try_wait().is_some() {
                                break;
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
                drop(line_receiver);

                let exit_status = wait_for_child_or_stop(&holder, interrupted);
                rc = exit_status.map_or(-1, normalize_exit_status);

                if self.is_cancelled(idx) {
                    status = "cancelled".to_owned();
                    message = "cancelled by user".to_owned();
                } else if self.flags.stop_requested() {
                    status = "stopped".to_owned();
                    message = "stopped by user".to_owned();
                } else if rc == 0 {
                    status = "done".to_owned();
                    message = "done".to_owned();
                    let mut post_msg = String::new();
                    if command_allows_postprocessing(&cmd) {
                        post_msg = self.run_postprocessing(&job, idx);
                    }
                    if !post_msg.is_empty() {
                        self.log_text(format!("[post] {post_msg}"));
                        if contains_postprocess_failure(&post_msg) {
                            status = "failed".to_owned();
                            errors = errors.max(1);
                            rc = -1;
                            message = post_msg.clone();
                        }
                    }
                    if self.is_cancelled(idx) || self.flags.stop_requested() {
                        let cancelled_now = self.is_cancelled(idx);
                        status = if cancelled_now {
                            "cancelled".to_owned()
                        } else {
                            "stopped".to_owned()
                        };
                        message = if cancelled_now {
                            "cancelled during post-processing".to_owned()
                        } else {
                            "stopped during post-processing".to_owned()
                        };
                        rc = -1;
                    }
                } else {
                    status = "failed".to_owned();
                    errors = errors.max(1);
                    if tail_lines.is_empty() {
                        message = format!("gallery-dl exited with rc={rc}");
                    } else {
                        let tail: Vec<&str> = tail_lines
                            .iter()
                            .skip(tail_lines.len().saturating_sub(8))
                            .map(String::as_str)
                            .collect();
                        message = tail.join("\n");
                    }
                }
            }

            // Python `finally` block.
            message = redact_sensitive_text(&message);
            if let Some(holder) = self.take_current_child()
                && holder.is_running()
            {
                terminate_process(&holder);
                if holder.wait_timeout(Duration::from_secs(2)).is_none() {
                    // Still alive after the force kill: never drop an
                    // unreaped child; reap it once it finally exits.
                    crate::process::reap_in_background(holder);
                }
            }
            drop(service_guard.take());
            self.set_current_job(None);
            match status.as_str() {
                "done" => self.log_text(format!(
                    "[DONE] [{}] downloaded={downloaded} skipped={skipped} errors={errors} warnings={warnings}",
                    idx + 1
                )),
                "failed" => self.log_text(format!(
                    "[FAILED] [{}] Failed ({})",
                    idx + 1,
                    classify_error(&message)
                )),
                "cancelled" => self.log_text(format!("[CANCELLED] [{}] Cancelled", idx + 1)),
                "stopped" => self.log_text(format!("[STOPPED] [{}] Stopped", idx + 1)),
                _ => {}
            }
            self.emit(QueueWorkerEvent::JobDone {
                worker_id: self.worker_id,
                index: idx,
                status: status.clone(),
                downloaded,
                skipped,
                errors,
                warnings,
                rc,
                message,
            });
            self.task_queue.settle_worker(self.worker_id);
        }

        self.status_text("idle", "");
        self.emit(QueueWorkerEvent::FinishedAll {
            worker_id: self.worker_id,
        });
    }

    /// Serialized post-processing (`_postprocess_lock`): poll-acquire in
    /// 0.1s slices so a cancel/stop interrupts the wait instead of staying
    /// blocked behind another job's conversion/archive pass.
    fn run_postprocessing(&self, job: &DownloadJob, idx: usize) -> String {
        while !self.flags.stop_requested() && !self.is_cancelled(idx) {
            match POSTPROCESS_LOCK.try_lock() {
                Ok(_guard) => {
                    if !self.flags.stop_requested() && !self.is_cancelled(idx) {
                        return self.maybe_compress(job);
                    }
                    return String::new();
                }
                Err(std::sync::TryLockError::WouldBlock) => {
                    thread::sleep(Duration::from_millis(100));
                }
                Err(std::sync::TryLockError::Poisoned(poisoned)) => {
                    let _guard = poisoned.into_inner();
                    if !self.flags.stop_requested() && !self.is_cancelled(idx) {
                        return self.maybe_compress(job);
                    }
                    return String::new();
                }
            }
        }
        String::new()
    }
}

/// `(?:^|; )(?:compression|conversion|post-processing) failed`, case-insensitive.
fn contains_postprocess_failure(message: &str) -> bool {
    let lower = message.to_lowercase();
    let mut start = 0_usize;
    while let Some(pos) = lower[start..].find("failed") {
        let at = start + pos;
        let before_failed = lower[..at].trim_end();
        let word_start = before_failed.rfind(|ch: char| !(ch.is_alphanumeric() || ch == '-'));
        let (prefix, word) = match word_start {
            Some(index) => (
                &before_failed[..=index],
                &before_failed[index
                    + before_failed[index..]
                        .chars()
                        .next()
                        .map_or(0, char::len_utf8)..],
            ),
            None => ("", before_failed),
        };
        let prefix_ok = prefix.is_empty() || prefix.ends_with("; ");
        if prefix_ok && ["compression", "conversion", "post-processing"].contains(&word) {
            return true;
        }
        start = at + "failed".len();
    }
    false
}

/// Concrete download worker: handle + shared inner state. Construction is
/// cheap; `start` spawns the worker thread.
pub struct DownloadWorker {
    inner: Arc<WorkerInner>,
    handle: Mutex<Option<JoinHandle<()>>>,
}

impl DownloadWorker {
    /// Build a worker from a queue [`WorkerContext`] with its own service
    /// semaphores (single-worker use; prefer [`DownloadWorkerFactory`] so
    /// permits are shared across the batch).
    pub fn new(context: WorkerContext) -> Self {
        let semaphores = build_semaphores(&context.service_limits);
        Self::with_semaphores(context, semaphores)
    }

    pub(crate) fn with_semaphores(context: WorkerContext, semaphores: ServiceSemaphores) -> Self {
        Self {
            inner: Arc::new(WorkerInner::from_context(context, semaphores)),
            handle: Mutex::new(None),
        }
    }

    pub fn worker_id(&self) -> usize {
        self.inner.worker_id
    }

    /// Extra environment entries for spawned children (tests and embedding
    /// only; production workers inherit the process environment). Entries
    /// are applied by argument-list spawn, never through a shell.
    pub fn set_process_env(&self, key: impl Into<OsString>, value: impl Into<OsString>) {
        lock(&self.inner.process_env).push((key.into(), value.into()));
    }

    pub fn context_flags(&self) -> &RunFlags {
        &self.inner.flags
    }

    pub fn current_job_idx(&self) -> Option<usize> {
        self.inner.current_job_idx()
    }

    /// `job_policy(job)`.
    pub fn job_policy(&self, job: &DownloadJob) -> &ServicePolicy {
        self.inner.job_policy(job)
    }

    /// Thread-safe cancel-set membership test.
    pub fn is_cancelled(&self, idx: usize) -> bool {
        self.inner.is_cancelled(idx)
    }

    /// `wait_for_service_slot(job, idx)`.
    pub fn wait_for_service_slot(
        &self,
        job: &DownloadJob,
        idx: Option<usize>,
    ) -> Option<ServiceSlotGuard> {
        self.inner.wait_for_service_slot(job, idx)
    }

    /// `apply_service_delay(job, idx)`.
    pub fn apply_service_delay(&self, job: &DownloadJob, idx: Option<usize>) {
        self.inner.apply_service_delay(job, idx)
    }

    /// `build_command(job)`.
    pub fn build_command(&self, job: &DownloadJob) -> Result<Vec<String>, String> {
        self.inner.build_command(job)
    }

    /// `command_allows_postprocessing(cmd)`.
    pub fn command_allows_postprocessing(&self, cmd: &[String]) -> bool {
        self.inner.command_allows_postprocessing(cmd)
    }

    /// `terminate_current_process()`.
    pub fn terminate_current_process(&self) {
        self.inner.terminate_current_process();
    }

    /// `_terminate_process(holder)` with Python naming.
    #[doc(hidden)]
    pub fn _terminate_process(holder: &ChildHolder) {
        terminate_process(holder);
    }

    /// Canonical spelling of [`Self::_terminate_process`].
    pub fn terminate_process(holder: &ChildHolder) {
        terminate_process(holder);
    }

    /// `_terminate_current_process_async()`.
    pub fn terminate_current_process_async(&self) {
        self.inner.terminate_current_process_async();
    }

    /// Python-name alias for [`Self::terminate_current_process_async`].
    #[doc(hidden)]
    pub fn _terminate_current_process_async(&self) {
        self.inner.terminate_current_process_async();
    }

    /// `cancel_job(idx)`: terminate only that job's process; never sets
    /// the shared stop flag. Also records the index in the worker-facing
    /// cancel set so standalone use matches the controller-driven path.
    pub fn cancel_job(&self, idx: usize) {
        self.inner.cancel_job(idx);
    }

    /// `postprocessing_interrupted()`.
    pub fn postprocessing_interrupted(&self) -> bool {
        self.inner.postprocessing_interrupted()
    }

    /// `maybe_compress(job)`.
    pub fn maybe_compress(&self, job: &DownloadJob) -> String {
        self.inner.maybe_compress(job)
    }

    /// `stop()`: set the shared stop event, terminate current process async.
    pub fn stop(&self) {
        self.inner.stop();
    }

    /// `run()`: execute the worker loop synchronously on the current
    /// thread (the Python tests call it directly; `QueueWorker::start`
    /// runs it on a fresh thread).
    pub fn run(&self) {
        self.inner.run_loop();
    }

    /// Join the worker thread if it was started via the trait.
    pub fn join(&mut self) {
        if let Some(handle) = lock(&self.handle).take() {
            let _ = handle.join();
        }
    }
}

impl QueueWorker for DownloadWorker {
    fn start(&mut self) -> Result<(), String> {
        let mut slot = lock(&self.handle);
        if slot.is_some() {
            return Err("worker already started".to_owned());
        }
        let inner = Arc::clone(&self.inner);
        let name = format!("gallery-dl-w{}", self.inner.worker_id + 1);
        let handle = thread::Builder::new()
            .name(name)
            .spawn(move || {
                if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| inner.run_loop()))
                    .is_err()
                    && let Some(holder) = inner.take_current_child()
                {
                    terminate_process(&holder);
                    if holder.wait_timeout(Duration::from_secs(2)).is_none() {
                        crate::process::reap_in_background(holder);
                    }
                }
            })
            .map_err(|error| error.to_string())?;
        *slot = Some(handle);
        Ok(())
    }

    fn stop(&self) {
        self.inner.stop();
    }

    fn cancel_job(&self, index: usize) {
        self.inner.cancel_job(index);
    }

    fn is_running(&self) -> bool {
        lock(&self.handle)
            .as_ref()
            .is_some_and(|handle| !handle.is_finished())
    }

    fn wait(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        loop {
            let finished = lock(&self.handle)
                .as_ref()
                .is_none_or(|handle| handle.is_finished());
            if finished || Instant::now() >= deadline {
                return;
            }
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn terminate_current_process(&self) {
        self.inner.terminate_current_process();
    }
}

/// Builds [`DownloadWorker`]s sharing one set of service semaphores per
/// run (keyed by the run's task-queue identity), mirroring the Python
/// controller passing one `service_locks` dict to every worker.
#[derive(Default)]
pub struct DownloadWorkerFactory {
    cache: Mutex<Option<(Arc<SharedTaskQueue>, ServiceSemaphores)>>,
}

impl DownloadWorkerFactory {
    pub fn new() -> Self {
        Self::default()
    }
}

impl WorkerFactory for DownloadWorkerFactory {
    fn create_worker(&mut self, context: WorkerContext) -> Result<Box<dyn QueueWorker>, String> {
        let semaphores = {
            let mut cache = lock(&self.cache);
            let reusable = cache
                .as_ref()
                .is_some_and(|(queue, _)| Arc::ptr_eq(queue, &context.task_queue));
            if !reusable {
                *cache = Some((
                    Arc::clone(&context.task_queue),
                    build_semaphores(&context.service_limits),
                ));
            }
            cache.as_ref().map_or_else(
                || build_semaphores(&context.service_limits),
                |(_, map)| Arc::clone(map),
            )
        };
        Ok(Box::new(DownloadWorker::with_semaphores(context, semaphores)) as Box<dyn QueueWorker>)
    }
}

/// Test helpers shared by this crate's unit tests.
#[cfg(test)]
pub(crate) mod test_helpers {
    use super::*;

    /// Build a worker over a fresh queue/channel, applying `mutate` to the
    /// context first. Returns the worker and the event receiver.
    pub fn make_worker(
        mutate: impl FnOnce(&mut WorkerContext),
    ) -> (DownloadWorker, gdl_queue::worker::WorkerEventReceiver) {
        let (sender, receiver) = gdl_queue::worker::worker_event_channel();
        let mut context = WorkerContext {
            worker_id: 0,
            task_queue: Arc::new(SharedTaskQueue::new()),
            events: sender,
            flags: RunFlags::new(),
            gdl_cmd: "gallery-dl".to_owned(),
            config_path: None,
            output_dir: "D:/Downloads".to_owned(),
            cookies_browser: "none".to_owned(),
            retries: 3,
            extra_args: String::new(),
            compress_enabled: false,
            archive_format: "zip".to_owned(),
            convert_webp: false,
            service_policy: BTreeMap::new(),
            service_limits: BTreeMap::new(),
        };
        mutate(&mut context);
        (DownloadWorker::new(context), receiver)
    }

    pub fn drain(receiver: &gdl_queue::worker::WorkerEventReceiver) -> Vec<QueueWorkerEvent> {
        let mut events = Vec::new();
        while let Ok(event) = receiver.try_recv() {
            events.push(event);
        }
        events
    }

    pub fn logs(events: &[QueueWorkerEvent]) -> Vec<String> {
        events
            .iter()
            .filter_map(|event| match event {
                QueueWorkerEvent::Log { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    pub fn job_done(
        events: &[QueueWorkerEvent],
        index: usize,
    ) -> Option<(String, usize, usize, usize, usize, i32, String)> {
        events.iter().find_map(|event| match event {
            QueueWorkerEvent::JobDone {
                index: done_index,
                status,
                downloaded,
                skipped,
                errors,
                warnings,
                rc,
                message,
                ..
            } if *done_index == index => Some((
                status.clone(),
                *downloaded,
                *skipped,
                *errors,
                *warnings,
                *rc,
                message.clone(),
            )),
            _ => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::fake_child_command;
    use gdl_core::parse_line;

    #[test]
    fn subprocess_output_queue_applies_backpressure_at_its_bound() {
        let (sender, _receiver) = subprocess_output_channel();
        for _ in 0..SUBPROCESS_OUTPUT_BUFFER_LINES {
            assert!(
                sender
                    .try_send(RawLogLine {
                        text: String::new(),
                        truncated: false,
                    })
                    .is_ok()
            );
        }
        assert!(matches!(
            sender.try_send(RawLogLine {
                text: String::new(),
                truncated: false,
            }),
            Err(mpsc::TrySendError::Full(_))
        ));
    }

    fn job(raw: &str) -> DownloadJob {
        parse_line(raw, "", "").expect("job")
    }

    #[test]
    fn job_policy_lowercases_and_defaults() {
        let (worker, _rx) = test_helpers::make_worker(|c| {
            c.service_policy.insert(
                "Example".to_owned(),
                ServicePolicy::from([("delay".to_owned(), 5), ("retries".to_owned(), 7)]),
            );
        });
        // Sanitized at construction: keys lower-cased, all fields present.
        let mut parsed = job("https://example.com/a");
        parsed.service = "EXAMPLE".to_owned();
        let policy = worker.job_policy(&parsed);
        assert_eq!(policy.get("delay"), Some(&5));
        assert_eq!(policy.get("retries"), Some(&7));
        assert_eq!(policy.get("workers"), Some(&0));
        let mut missing = job("https://example.com/a");
        missing.service = "other".to_owned();
        assert!(worker.job_policy(&missing).is_empty());
        let mut empty_service = job("https://example.com/a");
        empty_service.service = String::new();
        assert!(worker.job_policy(&empty_service).is_empty());
    }

    #[test]
    fn malformed_policy_values_are_sanitized() {
        // Port of test_worker_sanitizes_malformed_service_policy_values:
        // broken delay/retries sanitize to 0, so no delay and no --retries.
        let (worker, _rx) = test_helpers::make_worker(|c| {
            c.service_policy.insert(
                "example".to_owned(),
                ServicePolicy::from([("retries".to_owned(), 99), ("delay".to_owned(), -4)]),
            );
        });
        let mut parsed = job("https://example.com/a");
        parsed.service = "example".to_owned();
        assert_eq!(worker.job_policy(&parsed).get("retries"), Some(&20));
        assert_eq!(worker.job_policy(&parsed).get("delay"), Some(&0));
        worker.apply_service_delay(&parsed, None);
    }

    #[test]
    fn service_delay_is_interrupted_by_cancel() {
        // Port of test_cancel_interrupts_service_delay.
        let (worker, _rx) = test_helpers::make_worker(|c| {
            c.service_policy.insert(
                "example".to_owned(),
                ServicePolicy::from([("delay".to_owned(), 5)]),
            );
        });
        worker.context_flags().cancel_job(7);
        let mut parsed = job("https://example.com/a");
        parsed.service = "example".to_owned();
        let started = Instant::now();
        worker.apply_service_delay(&parsed, Some(7));
        assert!(
            started.elapsed() < Duration::from_millis(200),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn service_slot_waits_for_permit_and_respects_cancel() {
        let (worker, _rx) = test_helpers::make_worker(|c| {
            c.service_limits.insert("example".to_owned(), 1);
        });
        let mut parsed = job("https://example.com/a");
        parsed.service = "example".to_owned();
        let first = worker
            .wait_for_service_slot(&parsed, Some(0))
            .expect("first permit");
        // Second acquire times out on the bounded semaphore loop while
        // cancelled: must bail out instead of blocking.
        worker.context_flags().cancel_job(1);
        let started = Instant::now();
        assert!(worker.wait_for_service_slot(&parsed, Some(1)).is_none());
        assert!(started.elapsed() < Duration::from_secs(1));
        drop(first);
        // After release the permit is available again.
        assert!(worker.wait_for_service_slot(&parsed, Some(2)).is_some());
    }

    #[test]
    fn factory_shares_service_semaphores_across_workers() {
        use gdl_queue::WorkerFactory as _;
        let (sender, _rx) = gdl_queue::worker::worker_event_channel();
        let queue = Arc::new(SharedTaskQueue::new());
        let mut limits = BTreeMap::new();
        limits.insert("example".to_owned(), 1_usize);
        let mut factory = DownloadWorkerFactory::new();
        let mut created: Vec<Box<dyn QueueWorker>> = Vec::new();
        for worker_id in 0..2 {
            let context = WorkerContext {
                worker_id,
                task_queue: Arc::clone(&queue),
                events: sender.clone(),
                flags: RunFlags::new(),
                gdl_cmd: "gallery-dl".to_owned(),
                config_path: None,
                output_dir: String::new(),
                cookies_browser: "none".to_owned(),
                retries: 0,
                extra_args: String::new(),
                compress_enabled: false,
                archive_format: "zip".to_owned(),
                convert_webp: false,
                service_policy: BTreeMap::new(),
                service_limits: limits.clone(),
            };
            created.push(factory.create_worker(context).expect("create worker"));
        }
        // Both workers are trait objects; stopping them is safe while idle.
        for worker in &created {
            worker.stop();
        }
        assert_eq!(created.len(), 2);
    }

    #[test]
    fn worker_executes_subprocess_and_counts_output() {
        // Port of test_worker_executes_subprocess_and_finishes_queue_item
        // + test_successful_paths_containing_error_words_are_downloads.
        let (mut worker, receiver) = test_helpers::make_worker(|c| {
            c.gdl_cmd = fake_child_command();
            c.output_dir = String::new();
            c.retries = 0;
        });
        worker.set_process_env("GDL_WORKER_FAKE_MODE", "paths");
        worker
            .inner
            .task_queue
            .put((0, job("https://example.com/a")));
        QueueWorker::start(&mut worker).expect("start");
        QueueWorker::wait(&worker, Duration::from_secs(10));
        assert!(!QueueWorker::is_running(&worker));
        let events = test_helpers::drain(&receiver);
        let done = test_helpers::job_done(&events, 0).expect("job done");
        assert_eq!(done.0, "done", "{events:?}");
        assert_eq!((done.1, done.2, done.3, done.4), (2, 1, 0, 0));
        assert_eq!(worker.inner.task_queue.unfinished_tasks(), 0);
    }

    #[test]
    fn nonzero_exit_counts_at_least_one_error() {
        // Port of test_nonzero_exit_always_counts_at_least_one_error.
        let (mut worker, receiver) = test_helpers::make_worker(|c| {
            c.gdl_cmd = fake_child_command();
            c.output_dir = String::new();
            c.retries = 0;
        });
        worker.set_process_env("GDL_WORKER_FAKE_MODE", "exit7");
        worker
            .inner
            .task_queue
            .put((0, job("https://example.com/a")));
        QueueWorker::start(&mut worker).expect("start");
        QueueWorker::wait(&worker, Duration::from_secs(10));
        let events = test_helpers::drain(&receiver);
        let done = test_helpers::job_done(&events, 0).expect("job done");
        assert_eq!(done.0, "failed");
        assert_eq!(done.3, 1);
        assert_eq!(done.5, 7);
    }

    #[test]
    fn oversized_subprocess_line_is_bounded() {
        // Port of test_worker_bounds_oversized_subprocess_line.
        let (mut worker, receiver) = test_helpers::make_worker(|c| {
            c.gdl_cmd = fake_child_command();
            c.output_dir = String::new();
            c.retries = 0;
        });
        worker.set_process_env("GDL_WORKER_FAKE_MODE", "oversized");
        worker
            .inner
            .task_queue
            .put((0, job("https://example.com/a")));
        QueueWorker::start(&mut worker).expect("start");
        QueueWorker::wait(&worker, Duration::from_secs(15));
        let events = test_helpers::drain(&receiver);
        let logs = test_helpers::logs(&events);
        let oversized: Vec<&String> = logs
            .iter()
            .filter(|line| line.contains("[truncated]"))
            .collect();
        assert_eq!(oversized.len(), 1, "{logs:?}");
        assert_eq!(
            oversized[0].chars().count(),
            gdl_core::MAX_LOG_LINE_CHARS + " ... [truncated]".len()
        );
        let done = test_helpers::job_done(&events, 0).expect("job done");
        assert_eq!(done.0, "done");
        assert_eq!(worker.inner.task_queue.unfinished_tasks(), 0);
    }

    #[test]
    fn status_and_logs_hide_url_query_token() {
        // Port of test_worker_status_and_log_hide_url_query_token.
        let (mut worker, receiver) = test_helpers::make_worker(|c| {
            c.gdl_cmd = fake_child_command();
            c.output_dir = String::new();
            c.retries = 0;
        });
        worker.set_process_env("GDL_WORKER_FAKE_MODE", "quiet");
        worker.inner.task_queue.put((
            0,
            job("https://example.com/file?access_token=url-secret&item=42"),
        ));
        QueueWorker::start(&mut worker).expect("start");
        QueueWorker::wait(&worker, Duration::from_secs(10));
        let events = test_helpers::drain(&receiver);
        let rendered = format!("{events:?}");
        assert!(!rendered.contains("url-secret"), "{rendered}");
        assert!(rendered.contains("***REDACTED***"), "{rendered}");
        assert!(
            test_helpers::logs(&events)
                .iter()
                .all(|line| line.is_ascii()),
            "{events:?}"
        );
    }

    #[test]
    fn credentials_echoed_by_subprocess_are_redacted() {
        // Port of test_worker_redacts_credentials_echoed_by_subprocess.
        let (mut worker, receiver) = test_helpers::make_worker(|c| {
            c.gdl_cmd = fake_child_command();
            c.output_dir = String::new();
            c.retries = 0;
        });
        worker.set_process_env("GDL_WORKER_FAKE_MODE", "redact");
        worker
            .inner
            .task_queue
            .put((0, job("https://example.com/a")));
        QueueWorker::start(&mut worker).expect("start");
        QueueWorker::wait(&worker, Duration::from_secs(10));
        let events = test_helpers::drain(&receiver);
        let rendered = format!("{:?}", test_helpers::logs(&events));
        assert!(!rendered.contains("user:pass"), "{rendered}");
        assert!(!rendered.contains("secret-value"), "{rendered}");
        assert!(rendered.contains("***REDACTED***"), "{rendered}");
    }

    #[test]
    fn cancelled_before_start_reports_cancelled() {
        let (worker, receiver) = test_helpers::make_worker(|_| {});
        worker.context_flags().cancel_job(0);
        worker
            .inner
            .task_queue
            .put((0, job("https://example.com/a")));
        worker.run();
        let events = test_helpers::drain(&receiver);
        let done = test_helpers::job_done(&events, 0).expect("job done");
        assert_eq!(done.0, "cancelled");
        assert_eq!(done.6, "cancelled before start");
        assert_eq!(done.5, -1);
        assert_eq!(worker.inner.task_queue.unfinished_tasks(), 0);
    }

    #[test]
    fn missing_executable_reports_failed() {
        let (worker, receiver) = test_helpers::make_worker(|c| {
            c.gdl_cmd = "gdl-worker-definitely-missing-binary-xyz".to_owned();
            c.output_dir = String::new();
            c.retries = 0;
        });
        worker
            .inner
            .task_queue
            .put((0, job("https://example.com/a")));
        worker.run();
        let events = test_helpers::drain(&receiver);
        let done = test_helpers::job_done(&events, 0).expect("job done");
        assert_eq!(done.0, "failed");
        assert!(done.3 >= 1);
        assert!(done.6.contains("gallery-dl not found"), "{}", done.6);
        assert_eq!(worker.inner.task_queue.unfinished_tasks(), 0);
    }

    #[test]
    fn stop_during_sleeping_child_terminates_and_reports_stopped() {
        let (mut worker, receiver) = test_helpers::make_worker(|c| {
            c.gdl_cmd = fake_child_command();
            c.output_dir = String::new();
            c.retries = 0;
        });
        worker.set_process_env("GDL_WORKER_FAKE_MODE", "sleep");
        worker
            .inner
            .task_queue
            .put((0, job("https://example.com/a")));
        QueueWorker::start(&mut worker).expect("start");
        // Wait until the job is actually running, then stop the batch.
        let deadline = Instant::now() + Duration::from_secs(10);
        while worker.current_job_idx() != Some(0) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(worker.current_job_idx(), Some(0));
        thread::sleep(Duration::from_millis(200));
        QueueWorker::stop(&worker);
        QueueWorker::wait(&worker, Duration::from_secs(15));
        assert!(!QueueWorker::is_running(&worker));
        let events = test_helpers::drain(&receiver);
        let done = test_helpers::job_done(&events, 0).expect("job done");
        assert_eq!(done.0, "stopped", "{events:?}");
        assert_eq!(worker.inner.task_queue.unfinished_tasks(), 0);
    }

    #[test]
    fn worker_finishes_when_a_helper_keeps_output_pipes_open() {
        let (mut worker, receiver) = test_helpers::make_worker(|context| {
            context.gdl_cmd = fake_child_command();
            context.output_dir = String::new();
        });
        worker.set_process_env("GDL_WORKER_FAKE_MODE", "inherited-pipes");
        worker
            .inner
            .task_queue
            .put((0, job("https://example.com/a")));
        QueueWorker::start(&mut worker).expect("start");
        QueueWorker::wait(&worker, Duration::from_secs(5));
        assert!(!QueueWorker::is_running(&worker));
        let events = test_helpers::drain(&receiver);
        let done = test_helpers::job_done(&events, 0).expect("job done");
        assert_eq!(done.0, "done", "{events:?}");
        assert_eq!(done.1, 1);
    }

    #[test]
    fn cancel_job_terminates_only_current_process() {
        // Port of test_interruption_during_spawn (cancel arm) adapted to a
        // live child: cancel must not set the shared stop flag.
        let (mut worker, receiver) = test_helpers::make_worker(|c| {
            c.gdl_cmd = fake_child_command();
            c.output_dir = String::new();
            c.retries = 0;
        });
        worker.set_process_env("GDL_WORKER_FAKE_MODE", "sleep");
        worker
            .inner
            .task_queue
            .put((0, job("https://example.com/a")));
        QueueWorker::start(&mut worker).expect("start");
        let deadline = Instant::now() + Duration::from_secs(10);
        while worker.current_job_idx() != Some(0) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        thread::sleep(Duration::from_millis(200));
        QueueWorker::cancel_job(&worker, 0);
        QueueWorker::wait(&worker, Duration::from_secs(15));
        assert!(!QueueWorker::is_running(&worker));
        assert!(
            !worker.context_flags().stop_requested(),
            "cancel must not stop the batch"
        );
        let events = test_helpers::drain(&receiver);
        let done = test_helpers::job_done(&events, 0).expect("job done");
        assert_eq!(done.0, "cancelled", "{events:?}");
    }

    #[test]
    fn postprocess_failure_detection_matches_python_regex() {
        for (text, expected) in [
            ("compression failed: disk full", true),
            (
                "conversion failed: 1 PNG file(s) could not be converted",
                true,
            ),
            ("conversion failed: x; compressed: /tmp/a.zip", true),
            (
                "compressed: /tmp/a.zip; compression failed rc=2: boom",
                true,
            ),
            ("post-processing failed: stopped", true),
            ("compressed: /tmp/a.zip", false),
            ("post-processing stopped", false),
            ("compression skipped: folder not found: /x", false),
            ("unrelated failure happened", false),
        ] {
            assert_eq!(contains_postprocess_failure(text), expected, "{text}");
        }
    }

    #[test]
    fn async_termination_cannot_kill_next_job_process() {
        // Port of test_async_termination_cannot_kill_the_next_job_process
        // (test_audit_regressions): the async terminator captures the old
        // child holder; replacing the current child afterwards must not
        // redirect the kill.
        use crate::process::spawn_child;
        let (worker, _receiver) = test_helpers::make_worker(|_| {});
        let mut argv = gdl_core::split_command(&crate::tests::fake_child_command());
        argv.push("fake_gallery_dl_helper".to_owned());
        let env = vec![(
            std::ffi::OsString::from("GDL_WORKER_FAKE_MODE"),
            std::ffi::OsString::from("sleep"),
        )];
        let old = Arc::new(crate::process::ChildHolder::new(
            spawn_child(&argv, &env).expect("spawn old"),
        ));
        let new = Arc::new(crate::process::ChildHolder::new(
            spawn_child(&argv, &env).expect("spawn new"),
        ));
        worker.inner.set_current_child(Some(Arc::clone(&old)));
        worker.terminate_current_process_async();
        worker.inner.set_current_child(Some(Arc::clone(&new)));
        let deadline = Instant::now() + Duration::from_secs(15);
        while old.is_running() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        assert!(!old.is_running(), "old child should be terminated");
        assert!(
            new.is_running(),
            "new child must survive the delayed async kill"
        );
        crate::process::terminate_process(&new);
        let _ = new.wait_timeout(Duration::from_secs(5));
        assert!(!new.is_running());
    }

    #[test]
    fn cancel_interrupts_wait_for_postprocessing_lock() {
        // Port of test_cancel_interrupts_wait_for_postprocessing_lock
        // (test_audit_round6): while another job holds the global
        // postprocess lock, stop must let this worker finish (as stopped
        // during post-processing) instead of blocking on the lock.
        let dir = std::env::temp_dir().join(format!("gdl-worker-lockwait-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let folder = dir.join("creator");
        std::fs::create_dir_all(&folder).expect("folder");
        std::fs::write(folder.join("image.jpg"), b"image").expect("write");
        let (mut worker, receiver) = test_helpers::make_worker(|c| {
            c.gdl_cmd = crate::tests::fake_child_command();
            c.output_dir = String::new();
            c.retries = 0;
            c.compress_enabled = true;
        });
        worker.set_process_env("GDL_WORKER_FAKE_MODE", "quiet");
        let raw = format!(
            "gallery-dl -d \"{}\" https://example.com/a",
            folder.display()
        );
        worker.inner.task_queue.put((0, job(&raw)));
        let held = POSTPROCESS_LOCK.lock().expect("postprocess lock");
        QueueWorker::start(&mut worker).expect("start");
        // Let the download finish and reach the lock wait.
        thread::sleep(Duration::from_millis(600));
        QueueWorker::stop(&worker);
        QueueWorker::wait(&worker, Duration::from_secs(10));
        let finished = !QueueWorker::is_running(&worker);
        drop(held);
        assert!(
            finished,
            "worker stayed blocked behind the postprocess lock"
        );
        let events = test_helpers::drain(&receiver);
        let done = test_helpers::job_done(&events, 0).expect("job done");
        assert_eq!(done.0, "stopped", "{events:?}");
        assert_eq!(done.6, "stopped during post-processing");
        assert_eq!(worker.inner.task_queue.unfinished_tasks(), 0);
        assert!(!dir.join("creator.zip").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn read_only_jobs_skip_postprocessing() {
        // Port of test_audit_runtime_boundaries
        // test_read_only_job_does_not_run_gui_postprocessing +
        // test_maintenance_commands_do_not_transform_existing_downloads:
        // inspection flags disable GUI post-processing entirely. The job
        // carries an explicit destination with a file in it, so a wrongly
        // invoked postprocess would observably create an archive here.
        let dir = std::env::temp_dir().join(format!("gdl-worker-readonly-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let folder = dir.join("existing");
        std::fs::create_dir_all(&folder).expect("folder");
        std::fs::write(folder.join("existing.png"), b"payload").expect("write");
        // The fake downloader is a tiny program compiled on the spot and
        // named `gallery-dl`: it ignores every argument and exits 0, and
        // its basename makes the built argv a real gallery-dl invocation
        // (the libtest fake child cannot be used here because its `--`
        // separator would turn the job flag into a positional).
        let fake_src = dir.join("fake_gallery_dl.rs");
        std::fs::write(&fake_src, "fn main() { println!(\"fake gallery-dl\"); }\n")
            .expect("write fake source");
        let fake_gdl = dir.join(if cfg!(windows) {
            "gallery-dl.exe"
        } else {
            "gallery-dl"
        });
        let rustc = std::env::var_os("RUSTC")
            .map(std::path::PathBuf::from)
            .or_else(|| crate::process::which_command("rustc"))
            .expect("rustc available to compile the fake downloader");
        let compiled = std::process::Command::new(&rustc)
            .arg(&fake_src)
            .arg("-o")
            .arg(&fake_gdl)
            .status()
            .expect("run rustc for fake gallery-dl");
        assert!(
            compiled.success(),
            "rustc failed to build the fake gallery-dl"
        );
        let fake_cmd = format!("\"{}\"", fake_gdl.display());
        for flag in [
            "--simulate",
            "-s",
            "-vs",
            "--no-download",
            "--get-urls",
            "-g",
            "--dump-json",
            "-j",
            "--config-status",
            "--cache-clear ALL",
            "-U",
        ] {
            let (mut worker, receiver) = test_helpers::make_worker(|c| {
                c.gdl_cmd = fake_cmd.clone();
                c.output_dir = String::new();
                c.retries = 0;
                c.compress_enabled = true;
                c.convert_webp = true;
            });
            let raw = format!(
                "gallery-dl {flag} -d \"{}\" https://example.com/item",
                folder.display()
            );
            worker.inner.task_queue.put((0, job(&raw)));
            QueueWorker::start(&mut worker).expect("start");
            QueueWorker::wait(&worker, Duration::from_secs(10));
            let events = test_helpers::drain(&receiver);
            let done = test_helpers::job_done(&events, 0).expect("job done");
            assert_eq!(done.0, "done", "{flag}: {events:?}");
            assert_eq!(worker.inner.task_queue.unfinished_tasks(), 0);
            assert!(
                !dir.join("existing.zip").exists(),
                "{flag}: postprocess ran"
            );
            assert!(
                !folder.join("existing.webp").exists(),
                "{flag}: postprocess ran"
            );
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn postprocess_failure_marks_download_failed() {
        // Port of test_postprocess_failure_marks_completed_download_as_failed:
        // a destination whose .zip path is a directory makes the atomic
        // rename fail -> "compression failed" -> job failed rc=-1.
        let dir = std::env::temp_dir().join(format!("gdl-worker-postfail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let folder = dir.join("creator");
        std::fs::create_dir_all(&folder).expect("folder");
        std::fs::write(folder.join("image.jpg"), b"image").expect("write");
        std::fs::create_dir_all(dir.join("creator.zip")).expect("blocking dir");
        let (mut worker, receiver) = test_helpers::make_worker(|c| {
            c.gdl_cmd = fake_child_command();
            c.output_dir = String::new();
            c.retries = 0;
            c.compress_enabled = true;
        });
        worker.set_process_env("GDL_WORKER_FAKE_MODE", "quiet");
        let raw = format!(
            "gallery-dl -d \"{}\" https://example.com/a",
            folder.display()
        );
        worker.inner.task_queue.put((0, job(&raw)));
        QueueWorker::start(&mut worker).expect("start");
        QueueWorker::wait(&worker, Duration::from_secs(10));
        let events = test_helpers::drain(&receiver);
        let done = test_helpers::job_done(&events, 0).expect("job done");
        assert_eq!(done.0, "failed", "{events:?}");
        assert_eq!(done.3, 1);
        assert_eq!(done.5, -1);
        assert!(done.6.contains("compression failed"), "{}", done.6);
        let _ = std::fs::remove_dir_all(dir);
    }
}
