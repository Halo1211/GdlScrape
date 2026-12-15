//! Worker abstraction replacing the concrete Qt `DownloadWorker`.
//!
//! Python's `queue_controller` builds every worker before starting any of
//! them, connects five Qt signals (`log`, `status`, `job_started`,
//! `job_done`, `finished_all`) and keeps the finished threads in a list
//! until the next batch replaces it. Here the signals become
//! [`QueueWorkerEvent`] values sent over a `std::sync::mpsc` channel, the
//! `QThread` lifecycle becomes the [`QueueWorker`] trait (implemented with
//! `std::thread` + `std::process` argument lists by the concrete worker
//! crate), and construction goes through [`WorkerFactory`] so a constructor
//! failure can be rolled back before any thread starts.

use std::collections::BTreeMap;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use gdl_core::ServicePolicy;

use crate::task_queue::{RunFlags, SharedTaskQueue};

/// Events emitted by workers, mirroring the five Qt signals connected in
/// `queue_controller._start_indices`:
///
/// - `log` -> [`QueueWorkerEvent::Log`] (`on_worker_log`)
/// - `status` -> [`QueueWorkerEvent::Status`] (`on_worker_status`)
/// - `job_started` -> [`QueueWorkerEvent::JobStarted`] (`on_job_started`)
/// - `job_done` -> [`QueueWorkerEvent::JobDone`] (`on_job_done`)
/// - `finished_all` -> [`QueueWorkerEvent::FinishedAll`]
///   (`on_worker_finished`)
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QueueWorkerEvent {
    Log {
        worker_id: usize,
        text: String,
    },
    Status {
        worker_id: usize,
        status: String,
        detail: String,
    },
    JobStarted {
        worker_id: usize,
        index: usize,
        url: String,
    },
    JobDone {
        worker_id: usize,
        index: usize,
        status: String,
        downloaded: usize,
        skipped: usize,
        errors: usize,
        warnings: usize,
        rc: i32,
        message: String,
    },
    FinishedAll {
        worker_id: usize,
    },
}

/// Everything the controller hands to one worker at construction time,
/// mirroring the positional `DownloadWorker(...)` arguments in
/// `_start_indices`. Process execution always uses argument lists built
/// from these fields; no shell is ever involved.
#[derive(Clone)]
pub struct WorkerContext {
    pub worker_id: usize,
    pub task_queue: Arc<SharedTaskQueue>,
    pub events: mpsc::Sender<QueueWorkerEvent>,
    pub flags: RunFlags,
    pub gdl_cmd: String,
    pub config_path: Option<String>,
    pub output_dir: String,
    /// `"none"` when an account profile supplies authentication, otherwise
    /// the cookies combo text (Python: `"none" if selected_account_id else
    /// self.combo_cookies.currentText()`).
    pub cookies_browser: String,
    pub retries: i64,
    /// Always `""` from the controller (Python passes `""` for extra args).
    pub extra_args: String,
    pub compress_enabled: bool,
    pub archive_format: String,
    pub convert_webp: bool,
    pub service_policy: BTreeMap<String, ServicePolicy>,
    /// Per-service worker permits (`BoundedSemaphore` values in Python),
    /// keyed by lower-cased service name, only for limits above zero.
    pub service_limits: BTreeMap<String, usize>,
}

/// A background download worker thread. Implementations run the blocking
/// subprocess work off the caller's (GUI) thread and report progress only
/// through the event channel in [`WorkerContext`].
pub trait QueueWorker: Send {
    /// `QThread.start()`; `Err` triggers the controller's rollback path.
    fn start(&mut self) -> Result<(), String>;
    /// Ask the worker to stop pulling new jobs and terminate the current
    /// process (Python `DownloadWorker.stop`).
    fn stop(&self);
    /// Cancel one job index (Python `DownloadWorker.cancel_job`).
    fn cancel_job(&self, index: usize);
    /// `QThread.isRunning()`.
    fn is_running(&self) -> bool;
    /// `QThread.wait(timeout_ms)` equivalent.
    fn wait(&self, timeout: Duration);
    /// Terminate the in-flight subprocess, if any (rollback path).
    fn terminate_current_process(&self) {}
}

/// Builds workers before any of them is started, mirroring the
/// construct-then-start loop in `_start_indices`: a construction failure
/// therefore leaves no partially-running batch to clean up beyond the
/// already-started workers, which the controller rolls back.
pub trait WorkerFactory: Send {
    fn create_worker(&mut self, context: WorkerContext) -> Result<Box<dyn QueueWorker>, String>;
}

/// Factory that refuses to build workers. Used as the controller default
/// until the GUI wires the concrete worker implementation; starting a run
/// with it exercises the same rollback path as a `DownloadWorker`
/// constructor failure in Python.
#[derive(Debug, Default)]
pub struct NullWorkerFactory;

impl WorkerFactory for NullWorkerFactory {
    fn create_worker(&mut self, _context: WorkerContext) -> Result<Box<dyn QueueWorker>, String> {
        Err("no worker factory configured".to_owned())
    }
}

/// Blanket factory for closures, convenient for adapters and tests.
impl<F> WorkerFactory for F
where
    F: FnMut(WorkerContext) -> Result<Box<dyn QueueWorker>, String> + Send,
{
    fn create_worker(&mut self, context: WorkerContext) -> Result<Box<dyn QueueWorker>, String> {
        self(context)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// Minimal thread-backed worker used by the scheduling tests: starts a
    /// real `std::thread`, reports `FinishedAll` once, honors `stop`.
    pub(crate) struct InstantWorker {
        context: WorkerContext,
        stopped: Arc<AtomicBool>,
        handle: Option<std::thread::JoinHandle<()>>,
        reject_start: bool,
        reject_create: bool,
    }

    impl InstantWorker {
        fn new(context: WorkerContext, reject_start: bool, reject_create: bool) -> Self {
            Self {
                context,
                stopped: Arc::new(AtomicBool::new(false)),
                handle: None,
                reject_start,
                reject_create,
            }
        }
    }

    impl QueueWorker for InstantWorker {
        fn start(&mut self) -> Result<(), String> {
            if self.reject_start {
                return Err("QThread.start() failed (simulated)".to_owned());
            }
            let sender = self.context.events.clone();
            let worker_id = self.context.worker_id;
            let stopped = Arc::clone(&self.stopped);
            self.handle = Some(std::thread::spawn(move || {
                if !stopped.load(Ordering::SeqCst) {
                    let _ = sender.send(QueueWorkerEvent::FinishedAll { worker_id });
                }
            }));
            Ok(())
        }

        fn stop(&self) {
            self.stopped.store(true, Ordering::SeqCst);
        }

        fn cancel_job(&self, _index: usize) {}

        fn is_running(&self) -> bool {
            self.handle
                .as_ref()
                .is_some_and(|handle| !handle.is_finished())
        }

        fn wait(&self, _timeout: Duration) {}
    }

    pub(crate) fn instant_factory(
        reject_start_on: Option<usize>,
        reject_create_on: Option<usize>,
    ) -> impl FnMut(WorkerContext) -> Result<Box<dyn QueueWorker>, String> {
        move |context: WorkerContext| {
            if reject_create_on == Some(context.worker_id) {
                return Err("DownloadWorker constructor failed (simulated)".to_owned());
            }
            Ok(Box::new(InstantWorker::new(
                context.clone(),
                reject_start_on == Some(context.worker_id),
                false,
            )) as Box<dyn QueueWorker>)
        }
    }

    #[test]
    fn null_factory_rejects_creation() {
        let (sender, _receiver) = mpsc::channel();
        let mut factory = NullWorkerFactory;
        let result = factory.create_worker(WorkerContext {
            worker_id: 0,
            task_queue: Arc::new(SharedTaskQueue::new()),
            events: sender,
            flags: RunFlags::new(),
            gdl_cmd: "gallery-dl".into(),
            config_path: None,
            output_dir: String::new(),
            cookies_browser: "none".into(),
            retries: 0,
            extra_args: String::new(),
            compress_enabled: false,
            archive_format: "zip".into(),
            convert_webp: false,
            service_policy: BTreeMap::new(),
            service_limits: BTreeMap::new(),
        });
        assert_eq!(
            result.map(|_| ()),
            Err("no worker factory configured".to_owned())
        );
    }

    #[test]
    fn instant_worker_reports_finished_all() {
        let (sender, receiver) = mpsc::channel();
        let mut worker = InstantWorker::new(
            WorkerContext {
                worker_id: 3,
                task_queue: Arc::new(SharedTaskQueue::new()),
                events: sender,
                flags: RunFlags::new(),
                gdl_cmd: "gallery-dl".into(),
                config_path: None,
                output_dir: String::new(),
                cookies_browser: "none".into(),
                retries: 0,
                extra_args: String::new(),
                compress_enabled: false,
                archive_format: "zip".into(),
                convert_webp: false,
                service_policy: BTreeMap::new(),
                service_limits: BTreeMap::new(),
            },
            false,
            false,
        );
        worker.start().expect("start");
        worker.wait(Duration::from_secs(1));
        assert_eq!(
            receiver
                .recv_timeout(Duration::from_secs(5))
                .expect("event"),
            QueueWorkerEvent::FinishedAll { worker_id: 3 }
        );
        assert!(!worker.reject_create);
    }
}
